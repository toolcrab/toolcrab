//! The equalizer's "Points" graph on screen: paints the numbers of `graph` and turns the mouse
//! into its calls. It keeps the curve it shows and tells its owner what the user did
//! (`GraphEvent`); it saves nothing.

use gpui::prelude::*;
use gpui::{
    App, BorderStyle, Bounds, Context, Entity, EventEmitter, Font, Hitbox, HitboxBehavior, Hsla,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point,
    SharedString, TextAlign, TextRun, Window, canvas, div, fill, point, px, quad, size,
};
use gpui_component::ActiveTheme;
use toolcrab_platform::equalizer::EqCurve;
use toolcrab_ui::tokens;

use super::graph::{self, GRAPH_HEIGHT, Grab, HANDLE_RADIUS, Plot, SCALE_WIDTH};
use super::logic::EQ_LABEL_HEIGHT;

/// Line width of the curve and of a handle's edge.
const STROKE: f32 = 2.0;
/// Outer radius of the ring around the selected handle, within the plot's side room.
const RING_RADIUS: f32 = HANDLE_RADIUS + 3.5;
const _: () = assert!(RING_RADIUS <= graph::PLOT_SIDE_ROOM);

/// What the user did in the graph. What the owner sets itself is not reported.
#[derive(Copy, Clone, PartialEq, Debug)]
pub enum GraphEvent {
    /// Another point is selected, or none.
    Selected(Option<usize>),
    /// The curve changed under a drag that goes on: play it, do not save it yet.
    Dragged(EqCurve),
    /// The drag is over: save this curve. Once per drag that sent `Dragged`.
    DragEnded(EqCurve),
}

/// A point held by the mouse.
struct Held {
    grab: Grab,
    /// `Dragged` was sent.
    moved: bool,
    /// The last curve the owner set meanwhile.
    outside: Option<EqCurve>,
}

/// The graph of one equalizer, `GRAPH_HEIGHT` high and as wide as its parent. Make a new view
/// for another equalizer: a drag under way would end with the old one's curve.
pub struct GraphView {
    curve: EqCurve,
    selected: Option<usize>,
    disabled: bool,
    held: Option<Held>,
}

impl EventEmitter<GraphEvent> for GraphView {}

impl GraphView {
    /// The graph of `curve`, enabled, with no point selected.
    pub fn new(curve: EqCurve) -> Self {
        Self {
            curve,
            selected: None,
            disabled: false,
            held: None,
        }
    }

    /// The curve as shown, a drag under way included.
    pub fn curve(&self) -> &EqCurve {
        &self.curve
    }

    /// The slot of the selected point; `None` also when that slot is empty in the curve.
    pub fn selected(&self) -> Option<usize> {
        self.selected
            .filter(|&slot| matches!(self.curve.bands.get(slot), Some(Some(_))))
    }

    /// Whether the mouse holds a point.
    pub fn dragging(&self) -> bool {
        self.held.is_some()
    }

    /// Shows `curve`. While the mouse holds a point the shown curve stays, so the handle does not
    /// jump: a drag that moves the point wins and `curve` is dropped, a press that moves nothing
    /// shows the last `curve` at its release.
    pub fn set_curve(&mut self, curve: EqCurve, cx: &mut Context<Self>) {
        if let Some(held) = &mut self.held {
            held.outside = Some(curve);
        } else if self.curve != curve {
            self.curve = curve;
            cx.notify();
        }
    }

    /// Selects the point in `slot`, or none; at once, also during a drag, which goes on with the
    /// point it holds.
    pub fn set_selected(&mut self, slot: Option<usize>, cx: &mut Context<Self>) {
        if self.selected != slot {
            self.selected = slot;
            cx.notify();
        }
    }

    /// Disabled, the graph is dimmed and takes no press; a drag under way ends as at a release.
    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if self.disabled != disabled {
            self.disabled = disabled;
            if disabled {
                self.release(cx);
            }
            cx.notify();
        }
    }

    /// The left button goes down at `at`; returns whether it took a handle.
    fn press(&mut self, plot: &Plot, at: (f32, f32), cx: &mut Context<Self>) -> bool {
        if self.disabled {
            return false;
        }
        // The release of an earlier press may have been lost.
        self.release(cx);
        let grab = graph::hit(&self.curve, plot, at, self.selected);
        let selected = grab.map(|grab| grab.slot);
        if self.selected != selected {
            self.selected = selected;
            cx.emit(GraphEvent::Selected(selected));
        }
        self.held = grab.map(|grab| Held {
            grab,
            moved: false,
            outside: None,
        });
        cx.notify();
        grab.is_some()
    }

    fn drag_to(&mut self, plot: &Plot, at: (f32, f32), cx: &mut Context<Self>) {
        let Some(held) = &mut self.held else { return };
        let next = graph::drag(&self.curve, plot, held.grab, at);
        if next != self.curve {
            held.moved = true;
            self.curve = next;
            cx.emit(GraphEvent::Dragged(next));
            cx.notify();
        }
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        let Some(held) = self.held.take() else { return };
        if held.moved {
            cx.emit(GraphEvent::DragEnded(self.curve));
        } else if let Some(outside) = held.outside {
            self.curve = outside;
        }
        cx.notify();
    }
}

impl Render for GraphView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        div()
            .flex_none()
            .w_full()
            .h(px(GRAPH_HEIGHT))
            .when(self.disabled, |this| this.opacity(0.5))
            .child(
                canvas(
                    |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                    move |bounds, hitbox, window, cx| {
                        let plot = Plot::in_graph(
                            f32::from(bounds.origin.x),
                            f32::from(bounds.origin.y),
                            f32::from(bounds.size.width),
                        );
                        let (curve, selected) = {
                            let view = view.read(cx);
                            (view.curve, view.selected())
                        };
                        paint_grid(&plot, f32::from(bounds.origin.x), window, cx);
                        paint_curve(&curve, &plot, window, cx);
                        paint_handles(&curve, &plot, selected, window, cx);
                        listen(view, plot, hitbox, window);
                    },
                )
                .size_full(),
            )
    }
}

/// The mouse, for the frame being painted. Moves and releases are heard from the whole window,
/// so a drag goes on outside the view.
fn listen(view: Entity<GraphView>, plot: Plot, hitbox: Hitbox, window: &mut Window) {
    let at = |position: Point<Pixels>| (f32::from(position.x), f32::from(position.y));
    let (press, drag, release) = (view.clone(), view.clone(), view);
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase.bubble()
            && event.button == MouseButton::Left
            && hitbox.is_hovered(window)
            && press.update(cx, |view, cx| view.press(&plot, at(event.position), cx))
        {
            cx.stop_propagation();
        }
    });
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase.capture() && drag.read(cx).dragging() {
            drag.update(cx, |view, cx| match event.pressed_button {
                Some(_) => view.drag_to(&plot, at(event.position), cx),
                // The button went up where the window did not hear it.
                None => view.release(cx),
            });
        }
    });
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase.capture() && event.button == MouseButton::Left && release.read(cx).dragging() {
            release.update(cx, |view, cx| view.release(cx));
        }
    });
}

/// The grid with its labels: gains right-aligned in the scale at `left`, frequencies centred
/// under their lines.
fn paint_grid(plot: &Plot, left: f32, window: &mut Window, cx: &mut App) {
    let theme = cx.theme();
    let (line, zero_line) = (theme.border, theme.muted_foreground.opacity(0.4));
    let (label, mono) = (theme.muted_foreground, theme.mono_font_family.clone());
    let zero_y = plot.y(0.0);
    let bottom = plot.top + plot.height;
    let font = window.text_style().font();
    let gain_font = gpui::font(mono);

    for (x, text) in graph::frequency_grid(plot) {
        window.paint_quad(fill(rect(x - 0.5, plot.top, 1.0, plot.height), line));
        paint_label(
            text,
            &font,
            label,
            (x, bottom),
            TextAlign::Center,
            window,
            cx,
        );
    }
    for (y, text) in graph::gain_grid(plot) {
        let colour = if y == zero_y { zero_line } else { line };
        window.paint_quad(fill(rect(plot.left, y - 0.5, plot.width, 1.0), colour));
        let at = (left + SCALE_WIDTH, y - EQ_LABEL_HEIGHT / 2.0);
        paint_label(text, &gain_font, label, at, TextAlign::Right, window, cx);
    }
}

/// One label in a line `EQ_LABEL_HEIGHT` high from `top`; `x` is its middle, or its right end
/// for `TextAlign::Right`.
fn paint_label(
    text: String,
    font: &Font,
    color: Hsla,
    (x, top): (f32, f32),
    align: TextAlign,
    window: &mut Window,
    cx: &mut App,
) {
    let run = TextRun {
        len: text.len(),
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let text = SharedString::from(text);
    let line = window
        .text_system()
        .shape_line(text, px(tokens::TEXT_SMALL), &[run], None);
    let width = f32::from(line.width());
    let left = match align {
        TextAlign::Right => x - width,
        _ => x - width / 2.0,
    };
    let origin = point(px(left), px(top));
    let height = px(EQ_LABEL_HEIGHT);
    if let Err(error) = line.paint(origin, height, TextAlign::Left, None, window, cx) {
        log::error!("equalizer graph label: {error}");
    }
}

fn paint_curve(curve: &EqCurve, plot: &Plot, window: &mut Window, cx: &App) {
    let mut path = PathBuilder::stroke(px(STROKE));
    for (index, (x, y)) in graph::curve_line(curve, plot).into_iter().enumerate() {
        let at = point(px(x), px(y));
        if index == 0 {
            path.move_to(at);
        } else {
            path.line_to(at);
        }
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, cx.theme().slider_bar);
    }
}

/// The handles: hollow, the selected one filled and in a ring.
fn paint_handles(
    curve: &EqCurve,
    plot: &Plot,
    selected: Option<usize>,
    window: &mut Window,
    cx: &App,
) {
    let theme = cx.theme();
    let (edge, background, ring) = (theme.slider_bar, theme.background, theme.foreground);
    for slot in drawing_order(curve, selected) {
        let Some(Some(band)) = curve.bands.get(slot) else {
            continue;
        };
        let centre = plot.handle(band);
        let inside = if selected == Some(slot) {
            paint_circle(centre, RING_RADIUS, background, ring, window);
            edge
        } else {
            background
        };
        paint_circle(centre, HANDLE_RADIUS, inside, edge, window);
    }
}

/// The slots in use, the one drawn on top last: by frequency, then the selected one.
fn drawing_order(curve: &EqCurve, selected: Option<usize>) -> Vec<usize> {
    let mut order = graph::by_frequency(curve);
    // Stable: the others keep their order.
    order.sort_by_key(|&slot| selected == Some(slot));
    order
}

fn paint_circle((x, y): (f32, f32), radius: f32, inside: Hsla, edge: Hsla, window: &mut Window) {
    window.paint_quad(quad(
        rect(x - radius, y - radius, 2.0 * radius, 2.0 * radius),
        px(radius),
        inside,
        px(STROKE),
        edge,
        BorderStyle::Solid,
    ));
}

fn rect(left: f32, top: f32, width: f32, height: f32) -> Bounds<Pixels> {
    Bounds::new(point(px(left), px(top)), size(px(width), px(height)))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use toolcrab_platform::equalizer::{BandKind, EqBand};

    use super::*;
    use crate::ui::graph::{HIT_RADIUS, PLOT_HEIGHT};

    const LEFT: f32 = 40.0;
    const TOP: f32 = 30.0;
    const WIDTH: f32 = 332.0;
    /// Slots of the points of `curve`: not in frequency order, with empty slots between.
    const HIGH: usize = 1;
    const LOW: usize = 4;

    /// The graph `WIDTH` wide with its corner at (`LEFT`, `TOP`), in a column too low for it, over
    /// a mark.
    struct Page {
        graph: Entity<GraphView>,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().pl(px(LEFT)).pt(px(TOP)).child(
                div()
                    .flex()
                    .flex_col()
                    .w(px(WIDTH))
                    .h(px(50.0))
                    .child(self.graph.clone())
                    .child(
                        div()
                            .flex_none()
                            .h(px(1.0))
                            .debug_selector(|| "under".into()),
                    ),
            )
        }
    }

    fn peak(hz: f32, db: f32) -> Option<EqBand> {
        Some(EqBand {
            kind: BandKind::Peak,
            hz,
            db,
            q: 1.0,
        })
    }

    fn curve() -> EqCurve {
        let mut curve = EqCurve::default();
        curve.bands[HIGH] = peak(4000.0, -6.0);
        curve.bands[LOW] = peak(200.0, 3.0);
        curve
    }

    fn plot() -> Plot {
        Plot::in_graph(LEFT, TOP, WIDTH)
    }

    /// The centre of the handle in `slot` of `curve`.
    fn handle(curve: &EqCurve, slot: usize) -> (f32, f32) {
        plot().handle(&curve.bands[slot].expect("a point"))
    }

    /// A graph of `curve()` in a window, what it reported, and the window.
    struct Shown<'a> {
        graph: Entity<GraphView>,
        events: Rc<RefCell<Vec<GraphEvent>>>,
        cx: &'a mut VisualTestContext,
    }

    impl Shown<'_> {
        fn new(cx: &mut TestAppContext) -> Shown<'_> {
            cx.update(gpui_component::init);
            let graph = cx.new(|_| GraphView::new(curve()));
            let events: Rc<RefCell<Vec<GraphEvent>>> = Rc::default();
            let heard = events.clone();
            cx.update(|cx| {
                cx.subscribe(&graph, move |_, event, _| heard.borrow_mut().push(*event))
                    .detach();
            });
            let page = graph.clone();
            let (_, cx) = cx.add_window_view(|_, _| Page { graph: page });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            Shown { graph, events, cx }
        }

        fn down(&mut self, (x, y): (f32, f32), button: MouseButton) {
            let at = point(px(x), px(y));
            self.cx.simulate_mouse_down(at, button, Modifiers::none());
        }

        fn drag(&mut self, (x, y): (f32, f32)) {
            self.move_with((x, y), Some(MouseButton::Left));
        }

        fn move_with(&mut self, (x, y): (f32, f32), button: Option<MouseButton>) {
            let at = point(px(x), px(y));
            self.cx.simulate_mouse_move(at, button, Modifiers::none());
        }

        fn up(&mut self, (x, y): (f32, f32), button: MouseButton) {
            let at = point(px(x), px(y));
            self.cx.simulate_mouse_up(at, button, Modifiers::none());
        }

        fn set(&mut self, change: impl FnOnce(&mut GraphView, &mut Context<GraphView>)) {
            self.graph.update(self.cx, change);
            self.cx.run_until_parked();
        }

        /// The events since the last call.
        fn events(&mut self) -> Vec<GraphEvent> {
            self.events.take()
        }

        fn curve(&mut self) -> EqCurve {
            self.graph.read_with(self.cx, |graph, _| *graph.curve())
        }

        fn selected(&mut self) -> Option<usize> {
            self.graph.read_with(self.cx, |graph, _| graph.selected())
        }

        fn dragging(&mut self) -> bool {
            self.graph.read_with(self.cx, |graph, _| graph.dragging())
        }
    }

    #[gpui::test]
    fn it_keeps_its_height_in_a_column_that_is_too_low(cx: &mut TestAppContext) {
        let shown = Shown::new(cx);
        let under = shown.cx.debug_bounds("under").expect("the mark is drawn");
        assert_eq!(f32::from(under.origin.y), TOP + GRAPH_HEIGHT);
    }

    #[gpui::test]
    fn a_press_on_a_handle_selects_it_and_changes_no_curve(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        for slot in [HIGH, LOW] {
            let at = handle(&curve(), slot);
            shown.down(at, MouseButton::Left);
            assert!(shown.dragging());
            shown.up(at, MouseButton::Left);
            assert_eq!(shown.events(), [GraphEvent::Selected(Some(slot))]);
            assert_eq!(shown.selected(), Some(slot));
        }
        let at = handle(&curve(), LOW);
        shown.down(at, MouseButton::Left);
        shown.up(at, MouseButton::Left);
        assert_eq!(shown.events(), [], "it was selected already");
        assert_eq!(shown.curve(), curve());
    }

    #[gpui::test]
    fn a_drag_reports_each_curve_and_the_release_the_last_one_once(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let (x, y) = handle(&curve(), LOW);
        // Off the centre: the offset must be kept.
        let start = (x + 5.0, y - 3.0);
        shown.down(start, MouseButton::Left);
        shown.events();
        let grab = Grab {
            slot: LOW,
            offset: (x - start.0, y - start.1),
        };
        let first = graph::drag(&curve(), &plot(), grab, (start.0 + 30.0, start.1 + 20.0));
        let last = graph::drag(&curve(), &plot(), grab, (start.0 + 60.0, start.1 - 10.0));
        assert!(first != curve() && last != first);
        shown.drag((start.0 + 30.0, start.1 + 20.0));
        shown.drag((start.0 + 30.0, start.1 + 20.0));
        assert_eq!(
            shown.events(),
            [GraphEvent::Dragged(first)],
            "the same place again is no change"
        );
        shown.drag((start.0 + 60.0, start.1 - 10.0));
        shown.up((start.0 + 60.0, start.1 - 10.0), MouseButton::Left);
        assert_eq!(
            shown.events(),
            [GraphEvent::Dragged(last), GraphEvent::DragEnded(last)]
        );
        assert_eq!(shown.curve(), last);

        shown.up((start.0 + 60.0, start.1 - 10.0), MouseButton::Left);
        shown.drag(start);
        assert_eq!(shown.events(), [], "after the release nothing is held");
        assert_eq!(shown.curve(), last);
    }

    #[gpui::test]
    fn a_drag_back_to_its_start_is_saved_too(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let (x, y) = handle(&curve(), LOW);
        shown.down((x, y), MouseButton::Left);
        shown.drag((x, y + 40.0));
        shown.drag((x, y));
        shown.up((x, y), MouseButton::Left);
        assert_eq!(
            shown.events().last(),
            Some(&GraphEvent::DragEnded(curve())),
            "the owner plays the curves in between"
        );
    }

    #[gpui::test]
    fn a_press_on_empty_plot_clears_the_selection_only(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        shown.set(|graph, cx| graph.set_selected(Some(LOW), cx));
        let empty = (plot().x(1000.0), plot().y(12.0));
        shown.down(empty, MouseButton::Left);
        shown.drag((empty.0 + 20.0, empty.1 + 20.0));
        shown.up((empty.0 + 20.0, empty.1 + 20.0), MouseButton::Left);
        assert_eq!(shown.events(), [GraphEvent::Selected(None)]);
        assert_eq!(shown.selected(), None);
        assert_eq!(shown.curve(), curve());

        shown.down(empty, MouseButton::Left);
        assert_eq!(shown.events(), [], "nothing was selected");
    }

    #[gpui::test]
    fn a_press_just_outside_the_hit_radius_takes_nothing(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let (x, y) = handle(&curve(), HIGH);
        for (dx, dy) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
            let at = |distance: f32| (x + dx * distance, y + dy * distance);
            shown.down(at(HIT_RADIUS + 1.0), MouseButton::Left);
            assert!(!shown.dragging(), "outside, towards {dx}, {dy}");
            assert_eq!(shown.events(), []);
            shown.up(at(HIT_RADIUS + 1.0), MouseButton::Left);

            shown.down(at(HIT_RADIUS - 1.0), MouseButton::Left);
            assert!(shown.dragging(), "inside, towards {dx}, {dy}");
            shown.up(at(HIT_RADIUS - 1.0), MouseButton::Left);
            shown.set(|graph, cx| graph.set_selected(None, cx));
            shown.events();
        }
    }

    #[gpui::test]
    fn a_drag_goes_on_and_ends_outside_the_view(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let start = handle(&curve(), LOW);
        let grab = Grab {
            slot: LOW,
            offset: (0.0, 0.0),
        };
        // Under the view, right of it, and out of the window.
        let outside = [
            (start.0, TOP + GRAPH_HEIGHT + 200.0),
            (LEFT + WIDTH + 200.0, start.1),
            (-50.0, -50.0),
        ];
        shown.down(start, MouseButton::Left);
        shown.events();
        for at in outside {
            shown.drag(at);
            let expected = graph::drag(&curve(), &plot(), grab, at);
            assert_eq!(shown.events(), [GraphEvent::Dragged(expected)], "{at:?}");
        }
        let last = shown.curve();
        shown.up(outside[2], MouseButton::Left);
        assert_eq!(shown.events(), [GraphEvent::DragEnded(last)]);
        assert!(!shown.dragging());
    }

    #[gpui::test]
    fn a_release_the_window_did_not_hear_ends_the_drag_at_the_next_move(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let (x, y) = handle(&curve(), LOW);
        shown.down((x, y), MouseButton::Left);
        shown.drag((x + 30.0, y));
        let last = shown.curve();
        shown.events();
        shown.move_with((x + 90.0, y + 20.0), None);
        assert_eq!(shown.events(), [GraphEvent::DragEnded(last)]);
        assert_eq!(shown.curve(), last, "that move is not part of the drag");
    }

    #[gpui::test]
    fn another_mouse_button_does_nothing(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let (x, y) = handle(&curve(), LOW);
        for button in [MouseButton::Right, MouseButton::Middle] {
            shown.down((x, y), button);
            shown.move_with((x + 30.0, y), Some(button));
            shown.up((x + 30.0, y), button);
            assert_eq!(shown.events(), [], "{button:?}");
        }

        shown.down((x, y), MouseButton::Left);
        shown.drag((x + 30.0, y));
        shown.events();
        shown.down((x + 30.0, y), MouseButton::Right);
        shown.up((x + 30.0, y), MouseButton::Right);
        assert_eq!(shown.events(), []);
        assert!(shown.dragging(), "the left button is still down");
    }

    #[gpui::test]
    fn disabled_it_takes_no_press(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        shown.set(|graph, cx| {
            graph.set_selected(Some(HIGH), cx);
            graph.set_disabled(true, cx);
        });
        let (x, y) = handle(&curve(), LOW);
        shown.down((x, y), MouseButton::Left);
        shown.drag((x + 30.0, y));
        shown.up((x + 30.0, y), MouseButton::Left);
        shown.down((plot().x(1000.0), plot().y(12.0)), MouseButton::Left);
        assert_eq!(shown.events(), []);
        assert_eq!(shown.selected(), Some(HIGH));
        assert_eq!(shown.curve(), curve());

        shown.set(|graph, cx| graph.set_disabled(false, cx));
        shown.down((x, y), MouseButton::Left);
        assert_eq!(shown.events(), [GraphEvent::Selected(Some(LOW))]);
    }

    #[gpui::test]
    fn disabling_ends_a_drag_as_a_release_does(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let (x, y) = handle(&curve(), LOW);
        shown.down((x, y), MouseButton::Left);
        shown.drag((x + 30.0, y));
        let last = shown.curve();
        shown.events();
        shown.set(|graph, cx| graph.set_disabled(true, cx));
        assert_eq!(shown.events(), [GraphEvent::DragEnded(last)]);
        shown.drag((x + 60.0, y));
        shown.up((x + 60.0, y), MouseButton::Left);
        assert_eq!(shown.events(), []);
        assert_eq!(shown.curve(), last);
    }

    /// A curve with the held point elsewhere and another point gone.
    fn other_curve() -> EqCurve {
        let mut other = EqCurve::default();
        other.bands[LOW] = peak(9000.0, -12.0);
        other
    }

    #[gpui::test]
    fn a_curve_set_during_a_drag_does_not_move_the_handle(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let (x, y) = handle(&curve(), LOW);
        shown.down((x, y), MouseButton::Left);
        shown.drag((x + 30.0, y));
        let held = shown.curve();
        shown.set(|graph, cx| graph.set_curve(other_curve(), cx));
        assert_eq!(shown.curve(), held);
        shown.events();

        let grab = Grab {
            slot: LOW,
            offset: (0.0, 0.0),
        };
        let last = graph::drag(&curve(), &plot(), grab, (x + 60.0, y));
        shown.drag((x + 60.0, y));
        shown.up((x + 60.0, y), MouseButton::Left);
        assert_eq!(
            shown.events(),
            [GraphEvent::Dragged(last), GraphEvent::DragEnded(last)]
        );
        assert_eq!(shown.curve(), last, "the drag wins");

        shown.set(|graph, cx| graph.set_curve(other_curve(), cx));
        assert_eq!(shown.curve(), other_curve(), "after it the owner does");
        assert_eq!(shown.events(), [], "the owner's own change is no event");
    }

    #[gpui::test]
    fn a_curve_set_during_a_press_without_a_move_shows_at_the_release(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let at = handle(&curve(), LOW);
        shown.down(at, MouseButton::Left);
        shown.events();
        shown.set(|graph, cx| graph.set_curve(other_curve(), cx));
        assert_eq!(shown.curve(), curve());
        shown.up(at, MouseButton::Left);
        assert_eq!(shown.curve(), other_curve());
        assert_eq!(shown.events(), [], "nothing to save");
    }

    #[gpui::test]
    fn a_selected_slot_without_a_point_counts_as_none(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        shown.set(|graph, cx| graph.set_selected(Some(HIGH), cx));
        assert_eq!(shown.selected(), Some(HIGH));
        shown.set(|graph, cx| graph.set_curve(other_curve(), cx));
        assert_eq!(shown.selected(), None);
        shown.set(|graph, cx| graph.set_selected(Some(99), cx));
        assert_eq!(shown.selected(), None);
        assert_eq!(shown.events(), []);
    }

    #[test]
    fn the_selected_handle_is_drawn_last() {
        let mut curve = curve();
        curve.bands[7] = peak(1000.0, 0.0);
        assert_eq!(drawing_order(&curve, None), [LOW, 7, HIGH]);
        assert_eq!(drawing_order(&curve, Some(LOW)), [7, HIGH, LOW]);
        assert_eq!(drawing_order(&curve, Some(HIGH)), [LOW, 7, HIGH]);
        assert_eq!(drawing_order(&curve, Some(0)), [LOW, 7, HIGH], "empty slot");
    }

    #[test]
    fn a_selected_handle_at_the_gain_limit_stays_whole() {
        let plot = plot();
        for db in [12.0, -12.0] {
            let y = plot.y(db);
            assert!(y - RING_RADIUS >= plot.top, "{db} dB");
            assert!(y + RING_RADIUS <= plot.top + PLOT_HEIGHT, "{db} dB");
        }
    }
}
