//! The equalizer's "Points" graph on screen: paints the numbers of `graph` and turns the mouse,
//! the keys and the buttons under it into its calls. It keeps the curve it shows and tells its
//! owner what the user did (`GraphEvent`); it saves nothing.

use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    AccessibleAction, App, BorderStyle, Bounds, Context, Div, Entity, EventEmitter, FocusHandle,
    Font, Hitbox, HitboxBehavior, Hsla, KeyBinding, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Orientation, Path, PathBuilder,
    Pixels, Point, Role, SharedString, Stateful, Subscription, TextAlign, TextRun, Window, canvas,
    div, fill, point, px, quad, relative, size,
};
use gpui_component::button::{Button, ButtonGroup, ButtonVariants};
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Selectable, Sizable, ThemeStyled, h_flex, v_flex};
use toolcrab_platform::equalizer::{BANDS, BandKind, EqBand, EqCurve, MAX_BAND_DB};
use toolcrab_ui::{t, tokens};

use super::graph::{
    self, DB_STEP, GRAPH_BODY_HEIGHT, GRAPH_HEIGHT, Grab, HANDLE_RADIUS, Nudge, PLOT_HEIGHT,
    PLOT_SIDE_ROOM, Plot, SCALE_WIDTH, WIDTH_STEP,
};
use super::logic::{BALANCE_ROW_HEIGHT, EQ_LABEL_HEIGHT};
use crate::service::EqPoints;

/// Line width of the curve and of a handle's edge.
const STROKE: f32 = 2.0;
/// Alpha of the area between the curve and 0 dB, in the curve's colour.
const FILL_ALPHA: f32 = 0.22;
/// Outer radius of the ring around the selected handle, within the plot's side room. A whole
/// 4 pt wider than the handle: both circles then start on a screen pixel at every scale in steps
/// of 25 %, so they share one centre.
const RING_RADIUS: f32 = HANDLE_RADIUS + 4.0;
const _: () = assert!(RING_RADIUS <= PLOT_SIDE_ROOM);
/// The kinds of a point, in the order of their buttons.
const KINDS: [BandKind; 3] = [BandKind::Peak, BandKind::LowShelf, BandKind::HighShelf];
/// The key context of a focused point.
const POINT_CONTEXT: &str = "EqGraphPoint";
/// The key context of the focused width slider.
const WIDTH_CONTEXT: &str = "EqGraphWidth";
/// The key context around the controls under the graph.
const CONTROLS_CONTEXT: &str = "EqGraphControls";
/// How far the mouse may slip, in px, before a press on a point becomes a drag; as gpui's own
/// `DRAG_THRESHOLD`, which is private.
const DRAG_THRESHOLD: f32 = 2.0;
/// Longer than the longest wait before a held key's first repeat that a system's settings offer:
/// 2 s on macOS and in GNOME, 5 s in KDE. Only a press after a release the graph never heard has
/// to wait this long.
pub(super) const REPEAT_GAP: Duration = Duration::from_secs(6);
/// The width slider's values are a `graph::width_share` in percent.
const PERCENT: f32 = 100.0;

/// An arrow key on the focused point; `large` with Shift.
#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = audio, no_json)]
struct MovePoint {
    way: Nudge,
    large: bool,
}

/// Enter on the focused point: on to its controls.
#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = audio, no_json)]
struct OpenControls;

/// Escape on one of the controls: back to their point.
#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = audio, no_json)]
struct BackToPoint;

/// An arrow key on the focused width slider; `large` with Shift.
#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = audio, no_json)]
struct StepWidth {
    wider: bool,
    large: bool,
}

/// The keys of a focused point and of the controls. They win over the mixer's keys around the graph.
/// Delete and Backspace are not among them: an action does not tell a held key from a press.
pub(super) fn key_bindings() -> impl Iterator<Item = KeyBinding> {
    [
        ("left", Nudge::Left, false),
        ("right", Nudge::Right, false),
        ("up", Nudge::Up, false),
        ("down", Nudge::Down, false),
        ("shift-left", Nudge::Left, true),
        ("shift-right", Nudge::Right, true),
        ("shift-up", Nudge::Up, true),
        ("shift-down", Nudge::Down, true),
    ]
    .into_iter()
    .map(|(keys, way, large)| KeyBinding::new(keys, MovePoint { way, large }, Some(POINT_CONTEXT)))
    .chain([
        KeyBinding::new("enter", OpenControls, Some(POINT_CONTEXT)),
        KeyBinding::new("escape", BackToPoint, Some(CONTROLS_CONTEXT)),
    ])
    .chain(
        [
            ("left", false, false),
            ("down", false, false),
            ("right", true, false),
            ("up", true, false),
            ("shift-left", false, true),
            ("shift-down", false, true),
            ("shift-right", true, true),
            ("shift-up", true, true),
        ]
        .map(|(keys, wider, large)| {
            KeyBinding::new(keys, StepWidth { wider, large }, Some(WIDTH_CONTEXT))
        }),
    )
}

/// What the user did in the graph. What the owner sets itself is not reported.
#[derive(Copy, Clone, PartialEq, Debug)]
pub enum GraphEvent {
    /// Another point is selected, or none.
    Selected(Option<usize>),
    /// The curve changed under a drag that goes on: play it, do not save it yet.
    Dragged(EqCurve),
    /// A finished change: play this curve and save it. Once at the end of a drag that sent
    /// `Dragged`; once per key step that changed the curve, per point added or removed, per
    /// new kind and for `clear`, with no `Dragged` before it.
    DragEnded(EqCurve),
}

/// What the mouse holds.
enum Grip {
    Point {
        grab: Grab,
        /// Where the press went down, until the mouse leaves its `DRAG_THRESHOLD`.
        pressed: Option<(f32, f32)>,
    },
    /// The width slider, for the point in this slot.
    Width(usize),
}

/// A drag, or a press that may become one.
struct Held {
    grip: Grip,
    /// The plot at the press. A held point counts from it, so a graph that moves meanwhile
    /// does not take the point along.
    plot: Plot,
    /// `Dragged` was sent.
    moved: bool,
    /// The last curve the owner set since the press or the last `Dragged`.
    outside: Option<EqCurve>,
}

/// The graph of one equalizer over its controls, `GRAPH_BODY_HEIGHT` high and as wide as its
/// parent. Make a new view for another equalizer: a drag under way would end with
/// the old one's curve.
pub struct GraphView {
    curve: EqCurve,
    selected: Option<usize>,
    disabled: bool,
    held: Option<Held>,
    /// The plot as last painted.
    plot: Option<Plot>,
    /// The focus of the point in each slot; it goes with the point when points cross.
    focus: [FocusHandle; BANDS],
    /// The focus of "Add point".
    add_focus: FocusHandle,
    /// The focus of "Remove point".
    remove_focus: FocusHandle,
    /// The focus of each kind button, in the order of `KINDS`.
    kind_focus: [FocusHandle; KINDS.len()],
    width: Entity<SliderState>,
    width_focus: FocusHandle,
    /// The last press took no handle.
    pressed_empty: bool,
    /// The last key-down that removes a point, a repeat included, while its release is not heard.
    remove_down_at: Option<Instant>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<GraphEvent> for GraphView {}

impl GraphView {
    /// The graph of `curve`, enabled, with no point selected.
    pub fn new(curve: EqCurve, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus: [FocusHandle; BANDS] = std::array::from_fn(|_| cx.focus_handle().tab_stop(true));
        let width = cx.new(|_| SliderState::new().min(0.0).max(PERCENT).step(1.0));
        let heard = cx.subscribe_in(&width, window, Self::on_width);
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.release_unheard(cx);
            }
        });
        let subscriptions = focus
            .iter()
            .enumerate()
            .map(|(slot, handle)| {
                cx.on_focus(handle, window, move |this, _, cx| {
                    this.select(Some(slot), cx)
                })
            })
            .chain([heard, activation])
            .collect();
        Self {
            curve,
            selected: None,
            disabled: false,
            held: None,
            plot: None,
            focus,
            add_focus: cx.focus_handle(),
            remove_focus: cx.focus_handle(),
            kind_focus: std::array::from_fn(|_| cx.focus_handle()),
            width,
            width_focus: cx.focus_handle().tab_stop(true),
            pressed_empty: false,
            remove_down_at: None,
            _subscriptions: subscriptions,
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

    /// Whether the mouse holds a point or the width slider.
    pub fn dragging(&self) -> bool {
        self.held.is_some()
    }

    /// Shows `curve`. While the mouse holds something the shown curve stays, so it does not jump
    /// under the hand: a drag that changes the curve wins and `curve` is dropped, a press that changes
    /// nothing shows the last `curve` at its release. A drag whose release is not heard does not win
    /// over a `curve` set after its last change.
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

    /// Disabled, the graph is dimmed and takes no press, focus or key; a drag under way ends
    /// as at a release.
    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if self.disabled != disabled {
            self.disabled = disabled;
            if disabled {
                self.release(cx);
            }
            cx.notify();
        }
    }

    /// Selects as the user does: a change is reported.
    fn select(&mut self, slot: Option<usize>, cx: &mut Context<Self>) {
        if self.selected != slot {
            self.selected = slot;
            cx.emit(GraphEvent::Selected(slot));
            cx.notify();
        }
    }

    /// Moves the point in `slot` by one key step; nothing while the mouse holds a point.
    fn step(&mut self, slot: usize, way: Nudge, large: bool, cx: &mut Context<Self>) {
        if self.disabled || self.dragging() {
            return;
        }
        // The owner may have selected another point, or none.
        self.select(Some(slot), cx);
        self.change(graph::nudge(&self.curve, slot, way, large), cx);
    }

    /// Moves the focus from the point in `slot` to the first of its controls; nothing while the
    /// mouse holds something.
    fn open_controls(&mut self, slot: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.disabled && !self.dragging() {
            // The owner may have selected another point, or none.
            self.select(Some(slot), cx);
            window.focus(&self.kind_focus[0], cx);
        }
    }

    /// Whether the focus is on a control that acts on the selected point.
    fn point_control_focused(&self, window: &Window) -> bool {
        [&self.remove_focus, &self.width_focus]
            .into_iter()
            .chain(&self.kind_focus)
            .any(|focus| focus.is_focused(window))
    }

    /// Moves the focus from a control to its point. The key goes on to the mixer's surroundings
    /// from "Add point", which belongs to no point, and during a drag.
    fn back_to_point(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.selected() {
            Some(slot)
                if !self.add_focus.is_focused(window)
                    && !self.dragging()
                    && !cx.has_active_drag() =>
            {
                window.focus(&self.focus[slot], cx)
            }
            _ => cx.propagate(),
        }
    }

    /// Makes the point in `slot` one of `kind`; nothing while the mouse holds a point. The focus
    /// stays where it is.
    fn set_kind(&mut self, slot: usize, kind: BandKind, cx: &mut Context<Self>) {
        if !self.disabled && !self.dragging() {
            self.change(graph::set_kind(&self.curve, slot, kind), cx);
        }
    }

    /// Makes the selected point one key step `wider` or narrower; nothing while the mouse holds
    /// something.
    fn step_width(&mut self, wider: bool, large: bool, cx: &mut Context<Self>) {
        if let Some(slot) = self.selected()
            && !self.disabled
            && !self.dragging()
        {
            self.change(graph::step_width(&self.curve, slot, wider, large), cx);
        }
    }

    /// The left button goes down on the width slider.
    fn hold_width(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The release of an earlier press may have been lost.
        self.release_unheard(cx);
        window.focus(&self.width_focus, cx);
        self.held = self.selected().zip(self.plot).map(|(slot, plot)| Held {
            grip: Grip::Width(slot),
            plot,
            moved: false,
            outside: None,
        });
    }

    fn on_width(
        &mut self,
        state: &Entity<SliderState>,
        event: &SliderEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let SliderEvent::Change(value) = event else {
            // A finger's lift; the mouse's was heard already.
            return self.release(cx);
        };
        // A finger sends no press of its own.
        if !self.dragging() && !self.disabled && window.last_input_was_touch() {
            self.hold_width(window, cx);
        }
        let share = value.end() / PERCENT;
        match &mut self.held {
            Some(Held {
                grip: Grip::Width(slot),
                moved,
                outside,
                ..
            }) => {
                let next = graph::set_width(&self.curve, *slot, share);
                if next != self.curve {
                    *moved = true;
                    *outside = None;
                    self.curve = next;
                    cx.emit(GraphEvent::Dragged(next));
                }
            }
            Some(_) => {}
            // The library's own drag outlives one that `release` ended early.
            None if cx.has_active_drag() => {}
            // A step of assistive technology on the slider itself: as an arrow key.
            None => {
                let band = self.selected().and_then(|slot| self.curve.bands[slot]);
                if let Some(band) = band {
                    self.step_width(share > graph::width_share(&band), false, cx);
                }
            }
        }
        // The next frame puts the slider where the curve is.
        state.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    /// Shows and reports `next` as a finished change, unless it is the curve shown already.
    fn change(&mut self, next: EqCurve, cx: &mut Context<Self>) {
        if next != self.curve {
            self.curve = next;
            cx.emit(GraphEvent::DragEnded(next));
            cx.notify();
        }
    }

    /// Adds a point at 0 dB in the widest free stretch; nothing when the curve is full.
    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hz = graph::free_hz(&self.curve);
        if !self.disabled
            && !self.dragging()
            && let Some((next, slot)) = graph::add(&self.curve, hz, 0.0)
        {
            self.finish(next, Some(slot), window, cx);
        }
    }

    /// Removes the point in `slot`. The next one up in frequency takes over the selection and the
    /// focus, after the last one the one below; "Add point" gets the focus when none is left.
    fn remove(&mut self, slot: usize, window: &mut Window, cx: &mut Context<Self>) {
        let next = graph::remove(&self.curve, slot);
        if self.disabled || self.dragging() || next == self.curve {
            return;
        }
        let neighbour = [true, false]
            .into_iter()
            .find_map(|forward| graph::neighbour(&self.curve, slot, forward));
        self.finish(next, neighbour, window, cx);
    }

    /// Delete or Backspace goes down on the point in `slot`: one press removes one point, however
    /// long the key is held.
    fn remove_key(
        &mut self,
        slot: usize,
        is_held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = cx.background_executor().now();
        let last = self.remove_down_at.replace(now);
        // gpui never sets `is_held` for these keys on macOS, nor for any key on X11.
        let repeats = is_held || last.is_some_and(|last| now.duration_since(last) < REPEAT_GAP);
        if !repeats {
            self.remove(slot, window, cx);
        }
    }

    /// Removes every point, with the focus on "Add point"; nothing on an empty graph or while the
    /// mouse holds something.
    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let none = EqCurve::default();
        if !self.disabled && !self.dragging() && self.curve != none {
            self.finish(none, None, window, cx);
        }
    }

    /// Shows and reports `next`, with the point in `slot` selected and focused.
    fn finish(
        &mut self,
        next: EqCurve,
        slot: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.curve = next;
        self.select(slot, cx);
        window.focus(slot.map_or(&self.add_focus, |slot| &self.focus[slot]), cx);
        cx.emit(GraphEvent::DragEnded(next));
        cx.notify();
    }

    /// The left button goes down at `at`, for the `clicks`th time in a row. Returns whether it
    /// took a handle or, as the second click on an empty place of the plot, added a point; that
    /// point gets the focus.
    fn press(
        &mut self,
        plot: &Plot,
        at: (f32, f32),
        clicks: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.disabled {
            return false;
        }
        // The release of an earlier press may have been lost.
        self.release_unheard(cx);
        let grab = graph::hit(&self.curve, plot, at, self.selected);
        let first_empty = std::mem::replace(&mut self.pressed_empty, grab.is_none());
        if grab.is_none()
            && first_empty
            && clicks == 2
            && plot.contains(at)
            && let Some((next, slot)) = graph::add_at(&self.curve, plot, at)
        {
            self.finish(next, Some(slot), window, cx);
            return true;
        }
        self.select(grab.map(|grab| grab.slot), cx);
        if let Some(grab) = grab {
            window.focus(&self.focus[grab.slot], cx);
        }
        self.held = grab.map(|grab| Held {
            grip: Grip::Point {
                grab,
                pressed: Some(at),
            },
            plot: *plot,
            moved: false,
            outside: None,
        });
        cx.notify();
        grab.is_some()
    }

    /// The mouse moves to `at` while it holds something; the graph's plot is `plot` now. A point
    /// stays where it is until the mouse has moved more than `DRAG_THRESHOLD` from its press.
    fn drag_to(&mut self, plot: &Plot, at: (f32, f32), cx: &mut Context<Self>) {
        let Some(held) = &mut self.held else { return };
        let Grip::Point { grab, pressed } = &mut held.grip else {
            // The library reads the width from the slider's box, which is as wide as the graph:
            // elsewhere, the same mouse would mean another width.
            if (plot.left, plot.width) != (held.plot.left, held.plot.width) {
                self.release(cx);
            }
            return;
        };
        if pressed.is_some_and(|(x, y)| (at.0 - x).hypot(at.1 - y) <= DRAG_THRESHOLD) {
            return;
        }
        *pressed = None;
        let next = graph::drag(&self.curve, &held.plot, *grab, at);
        if next != self.curve {
            held.moved = true;
            held.outside = None;
            self.curve = next;
            cx.emit(GraphEvent::Dragged(next));
            cx.notify();
        }
    }

    /// Ends a drag under way as the mouse's release does; further moves of the mouse change nothing.
    pub fn release(&mut self, cx: &mut Context<Self>) {
        let Some(held) = self.held.take() else { return };
        if held.moved {
            cx.emit(GraphEvent::DragEnded(self.curve));
        } else if let Some(outside) = held.outside {
            self.curve = outside;
        }
        cx.notify();
    }

    /// Ends a drag under way whose release went elsewhere, however long ago. A curve the owner set
    /// after the last `Dragged` is newer than the drag: it shows and nothing is reported. Without
    /// one, or when it only repeats the drag's own, the drag ends as in `release`.
    fn release_unheard(&mut self, cx: &mut Context<Self>) {
        if let Some(held) = &mut self.held {
            // Compared as stored: the service answers a drag with its curve rounded.
            let newer = held.outside.is_some_and(|outside| {
                EqPoints::from_curve(&outside) != EqPoints::from_curve(&self.curve)
            });
            if newer {
                held.moved = false;
            }
        }
        self.release(cx);
    }

    /// The Tab stop and the accessibility node of the point in `slot`, over its handle. The
    /// handle itself is painted by the canvas, which also takes the mouse.
    fn point(
        &self,
        slot: usize,
        band: &EqBand,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        // In a parent that lies over the plot, so x is a share of its width.
        let (x, y) = Plot {
            left: 0.0,
            top: 0.0,
            width: 1.0,
            height: PLOT_HEIGHT,
        }
        .handle(band);
        let focus = &self.focus[slot];
        let element = div()
            .id(("eq-graph-point", slot))
            .debug_selector(|| format!("point-{slot}"))
            .absolute()
            .left(relative(x))
            .top(px(y - RING_RADIUS))
            .ml(px(-RING_RADIUS))
            .size(px(2.0 * RING_RADIUS))
            .rounded_full()
            .border(px(STROKE))
            .border_color(cx.theme().transparent)
            .role(Role::Slider)
            .when_some(point_name(&self.curve, slot), |this, name| {
                this.aria_label(name)
            })
            .aria_numeric_value(f64::from(band.db))
            .aria_min_numeric_value(f64::from(-MAX_BAND_DB))
            .aria_max_numeric_value(f64::from(MAX_BAND_DB))
            .aria_numeric_value_step(f64::from(DB_STEP))
            .aria_orientation(Orientation::Vertical);
        if self.disabled {
            return element;
        }
        let assisted = |way| {
            let view = cx.weak_entity();
            move |_: Option<&_>, _: &mut Window, cx: &mut App| {
                // Fails only when the graph is gone.
                let _ = view.update(cx, |view, cx| view.step(slot, way, false, cx));
            }
        };
        element
            .on_a11y_action(AccessibleAction::Increment, assisted(Nudge::Up))
            .on_a11y_action(AccessibleAction::Decrement, assisted(Nudge::Down))
            .key_context(POINT_CONTEXT)
            .track_focus(focus)
            .on_action(cx.listener(move |this, step: &MovePoint, _, cx| {
                this.step(slot, step.way, step.large, cx)
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if removes(&event.keystroke) && event.keystroke.modifiers == Modifiers::none() {
                    this.remove_key(slot, event.is_held, window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(move |this, _: &OpenControls, window, cx| {
                this.open_controls(slot, window, cx)
            }))
            // Else any mouse button would focus this point, also where `press` takes another.
            .on_any_mouse_down(|_, window, _| window.prevent_default())
            .when(focus.is_focused(window), |this| {
                this.focus_ring_style(window, cx)
            })
    }

    fn add_button(&self, cx: &Context<Self>) -> Button {
        let full = no_room(&self.curve);
        Button::new("eq-add-point")
            .debug_selector(|| "eq-add-point".into())
            .label(t!("audio.equalizer.add_point"))
            .outline()
            .xsmall()
            .track_focus(&self.add_focus)
            .disabled(self.disabled || full.is_some())
            // Also the button's description for a screen reader.
            .when_some(full, |this, reason| {
                this.tooltip(toolcrab_ui::tooltip::text(reason))
            })
            .on_click(cx.listener(|this, _, window, cx| this.add(window, cx)))
    }

    fn remove_button(&self, cx: &Context<Self>) -> Button {
        let selected = self.selected();
        Button::new("eq-remove-point")
            .debug_selector(|| "eq-remove-point".into())
            .label(t!("audio.equalizer.remove_point"))
            .outline()
            .xsmall()
            .track_focus(&self.remove_focus)
            .disabled(self.disabled || selected.is_none())
            .map(|this| match selected {
                Some(slot) => this.on_click(
                    cx.listener(move |this, _, window, cx| this.remove(slot, window, cx)),
                ),
                None => this.tooltip(toolcrab_ui::tooltip::text(t!(
                    "audio.equalizer.select_point"
                ))),
            })
    }

    /// The choice of the selected point's kind; any point may be of any kind.
    fn kind_buttons(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let selected = self.selected();
        let current = selected.and_then(|slot| Some(self.curve.bands[slot]?.kind));
        let mut focus = self.kind_focus.iter();
        let buttons = KINDS.map(|kind| {
            let id = kind_id(kind);
            let on = current == Some(kind);
            let button = Button::new(id)
                .debug_selector(move || id.into())
                .label(kind_label(kind))
                // Only outline buttons draw a border; the same one keeps the row still.
                .border_1()
                .selected(on)
                .toggled(on)
                .disabled(self.disabled || selected.is_none())
                .when_some(focus.next(), |this, focus| this.track_focus(focus));
            let button = match selected {
                Some(slot) => button
                    .when_some(kind_name(&self.curve, slot, kind), |this, name| {
                        this.accessibility_label(name)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.set_kind(slot, kind, cx))),
                None => button.tooltip(toolcrab_ui::tooltip::text(t!(
                    "audio.equalizer.select_point"
                ))),
            };
            if on {
                button.primary()
            } else {
                button.outline()
            }
        });
        ButtonGroup::new("eq-kind").xsmall().children(buttons)
    }

    /// The width slider of the selected point: the library's slider in a box that takes the focus
    /// and the keys, which the slider itself does not.
    fn width_slider(&self, window: &Window, cx: &Context<Self>) -> Stateful<Div> {
        let selected = self.selected();
        let enabled = selected.is_some() && !self.disabled;
        let name = selected
            .and_then(|slot| width_name(&self.curve, slot))
            .unwrap_or_else(|| t!("audio.equalizer.width"));
        let element = div()
            .id("eq-width")
            .debug_selector(|| "eq-width".into())
            .relative()
            .flex()
            .items_center()
            .h_full()
            .flex_1()
            .min_w_0()
            // Half a thumb overhangs each end.
            .px_2()
            .rounded(cx.theme().radius)
            .role(Role::Slider)
            .aria_label(name)
            .aria_numeric_value(f64::from(self.width.read(cx).value().end()))
            .aria_min_numeric_value(0.0)
            .aria_max_numeric_value(f64::from(PERCENT))
            .aria_numeric_value_step(f64::from(WIDTH_STEP * PERCENT))
            .aria_orientation(Orientation::Horizontal)
            .child(
                // The library's slider has a node of its own; this box is the named one.
                div()
                    .id("eq-width-pointer")
                    .role(Role::Group)
                    .a11y_synthetic_children(|tree| tree.parent_node().set_hidden())
                    .flex()
                    .items_center()
                    .flex_1()
                    .min_w_0()
                    .child(Slider::new(&self.width).disabled(!enabled)),
            );
        if selected.is_none() {
            let reason = toolcrab_ui::tooltip::text(t!("audio.equalizer.select_point"));
            return element
                .tooltip(move |window, cx| Tooltip::new(reason.clone()).build(window, cx));
        }
        if !enabled {
            return element;
        }
        let assisted = |wider| {
            let view = cx.weak_entity();
            move |_: Option<&_>, _: &mut Window, cx: &mut App| {
                // Fails only when the graph is gone.
                let _ = view.update(cx, |view, cx| view.step_width(wider, false, cx));
            }
        };
        element
            .on_a11y_action(AccessibleAction::Increment, assisted(true))
            .on_a11y_action(AccessibleAction::Decrement, assisted(false))
            .key_context(WIDTH_CONTEXT)
            .track_focus(&self.width_focus)
            .on_action(cx.listener(|this, step: &StepWidth, _, cx| {
                this.step_width(step.wider, step.large, cx)
            }))
            .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                if event.button == MouseButton::Left {
                    this.hold_width(window, cx);
                }
            }))
            .when(self.width_focus.is_focused(window), |this| {
                this.focus_ring_style(window, cx)
            })
    }

    /// The selected point's number, kind, frequency and gain as text, or how to get one. No node
    /// for assistive technology: the point itself has this name.
    fn readout(&self) -> Div {
        let values = self
            .selected()
            .and_then(|slot| point_name(&self.curve, slot));
        // The longest hint is wider than the narrowest popover in body text.
        let size = match values {
            Some(_) => tokens::TEXT_BODY,
            None => tokens::TEXT_SMALL,
        };
        let text = SharedString::from(values.unwrap_or_else(|| t!("audio.equalizer.select_point")));
        let shown = text.clone();
        div()
            .debug_selector(move || format!("eq-readout: {shown}"))
            .whitespace_nowrap()
            .text_size(px(size))
            .when(self.disabled, |this| this.opacity(0.5))
            .child(text)
    }

    /// The lines under the graph, `CONTROL_LINES` of them; on each, the controls that are always
    /// there come first.
    fn controls(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let line = || h_flex().h(px(BALANCE_ROW_HEIGHT)).flex_none().gap_1();
        v_flex()
            .key_context(CONTROLS_CONTEXT)
            .on_action(
                cx.listener(|this, _: &BackToPoint, window, cx| this.back_to_point(window, cx)),
            )
            .flex_none()
            .gap_1()
            .child(
                line()
                    .debug_selector(|| "eq-readout".into())
                    .child(self.readout()),
            )
            .child(
                line()
                    .child(self.add_button(cx))
                    .child(self.remove_button(cx)),
            )
            .child(
                line()
                    // Enter held on a point repeats here; its release must not press a button.
                    .capture_key_down(|event, window, _| {
                        if event.is_held {
                            window.prevent_default();
                        }
                    })
                    .child(self.kind_buttons(cx)),
            )
            .child(
                line()
                    .text_size(px(tokens::TEXT_SMALL))
                    .child(div().flex_none().child(t!("audio.equalizer.width")))
                    .child(self.width_slider(window, cx)),
            )
    }
}

/// Whether the key of `keystroke` removes the focused point.
fn removes(keystroke: &Keystroke) -> bool {
    matches!(keystroke.key.as_str(), "delete" | "backspace")
}

/// The element id of the button for `kind`.
fn kind_id(kind: BandKind) -> &'static str {
    match kind {
        BandKind::Peak => "eq-kind-peak",
        BandKind::LowShelf => "eq-kind-low-shelf",
        BandKind::HighShelf => "eq-kind-high-shelf",
    }
}

/// The name of `kind` on screen.
fn kind_label(kind: BandKind) -> String {
    match kind {
        BandKind::Peak => t!("audio.equalizer.kind.peak"),
        BandKind::LowShelf => t!("audio.equalizer.kind.low_shelf"),
        BandKind::HighShelf => t!("audio.equalizer.kind.high_shelf"),
    }
}

/// The name of the button that makes the point in `slot` one of `kind`, for assistive
/// technology: "Point 2: High shelf".
fn kind_name(curve: &EqCurve, slot: usize, kind: BandKind) -> Option<String> {
    let number = graph::point_label(curve, slot)?.number;
    let kind = kind_label(kind);
    Some(t!("audio.equalizer.kind_of", number = number, kind = kind))
}

/// The name of the width slider for the point in `slot`: "Width of point 2".
fn width_name(curve: &EqCurve, slot: usize) -> Option<String> {
    let number = graph::point_label(curve, slot)?.number;
    Some(t!("audio.equalizer.width_of", number = number))
}

/// Why no point can be added to `curve`; `None` while there is room.
fn no_room(curve: &EqCurve) -> Option<String> {
    let full = curve.bands.iter().all(Option::is_some);
    full.then(|| t!("audio.equalizer.points_full", count = BANDS))
}

/// The point in `slot` in words, on screen and for assistive technology: "Point 2, High shelf,
/// 1.2 kHz, +4.5 dB".
fn point_name(curve: &EqCurve, slot: usize) -> Option<String> {
    let label = graph::point_label(curve, slot)?;
    Some(
        t!(
            "audio.equalizer.point",
            number = label.number,
            kind = kind_label(label.kind),
            hz = label.hz,
            db = label.db
        )
        .to_string(),
    )
}

impl Render for GraphView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let gone = |(focus, band): (&FocusHandle, &Option<EqBand>)| {
            band.is_none() && focus.is_focused(window)
        };
        // The owner took the focused point or the focused control's point away, e.g. after a
        // failed change.
        let control_gone = self.selected().is_none() && self.point_control_focused(window);
        if !self.disabled && (control_gone || self.focus.iter().zip(&self.curve.bands).any(gone)) {
            window.focus(&self.add_focus, cx);
        }
        let band = self.selected().and_then(|slot| self.curve.bands[slot]);
        let width = band.map_or(0.0, |band| PERCENT * graph::width_share(&band));
        if self.width.read(cx).value().end() != width {
            self.width
                .update(cx, |state, cx| state.set_value(width, window, cx));
        }
        let view = cx.entity();
        let points: Vec<_> = graph::by_frequency(&self.curve)
            .into_iter()
            .filter_map(|slot| Some(self.point(slot, &self.curve.bands[slot]?, window, cx)))
            .collect();
        let graph = div()
            .relative()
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
                        let (curve, selected) = view.update(cx, |view, _| {
                            view.plot = Some(plot);
                            (view.curve, view.selected())
                        });
                        paint_grid(&plot, f32::from(bounds.origin.x), window, cx);
                        paint_curve(&curve, &plot, window, cx);
                        paint_handles(&curve, &plot, selected, window, cx);
                        listen(view, plot, hitbox, window);
                    },
                )
                .size_full(),
            )
            .child(
                // Lies over the plot, as `Plot::in_graph` places it.
                div()
                    .absolute()
                    .top_0()
                    .left(px(SCALE_WIDTH + PLOT_SIDE_ROOM))
                    .right(px(PLOT_SIDE_ROOM))
                    .h(px(PLOT_HEIGHT))
                    .children(points),
            );
        v_flex()
            // Here, as the key comes up on the point that took over the focus, or on "Add point".
            .capture_key_up(cx.listener(|this, event: &KeyUpEvent, _, _| {
                if removes(&event.keystroke) {
                    this.remove_down_at = None;
                }
            }))
            .flex_none()
            .w_full()
            .h(px(GRAPH_BODY_HEIGHT))
            .gap_1()
            .child(graph)
            .child(self.controls(window, cx))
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
            && press.update(cx, |view, cx| {
                view.press(&plot, at(event.position), event.click_count, window, cx)
            })
        {
            cx.stop_propagation();
        }
    });
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase.capture() && drag.read(cx).dragging() {
            drag.update(cx, |view, cx| match event.pressed_button {
                Some(_) => view.drag_to(&plot, at(event.position), cx),
                // The button went up where the window did not hear it.
                None => view.release_unheard(cx),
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

/// The curve over the see-through area between it and 0 dB.
fn paint_curve(curve: &EqCurve, plot: &Plot, window: &mut Window, cx: &App) {
    let colour = cx.theme().slider_bar;
    let line = graph::curve_line(curve, plot);
    if let Some(area) = area_path(&line, plot) {
        window.paint_path(area, colour.opacity(FILL_ALPHA));
    }
    let mut path = PathBuilder::stroke(px(STROKE));
    path.add_polygon(&points(&line), false);
    if let Ok(path) = path.build() {
        window.paint_path(path, colour);
    }
}

/// The area between `line` and 0 dB; `None` for a flat curve.
fn area_path(line: &[(f32, f32)], plot: &Plot) -> Option<Path<Pixels>> {
    let outlines = graph::fill_outlines(line, plot);
    if outlines.is_empty() {
        return None;
    }
    let mut path = PathBuilder::fill();
    for outline in &outlines {
        path.add_polygon(&points(outline), true);
    }
    path.build().ok()
}

fn points(line: &[(f32, f32)]) -> Vec<Point<Pixels>> {
    line.iter().map(|&(x, y)| point(px(x), px(y))).collect()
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
pub(super) mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{TestAppContext, TouchEvent, TouchId, TouchPhase, VisualTestContext, accesskit};
    use toolcrab_platform::equalizer::EqPreset;

    use super::*;
    use crate::ui::graph::HIT_RADIUS;
    use crate::ui::{EQUALIZER_CONTEXT, ResetVolume, VolumeDown, VolumeDownFine};

    /// Escape around the mixer, as in the popover.
    #[derive(Clone, PartialEq, Debug, gpui::Action)]
    #[action(namespace = audio_test, no_json)]
    struct Dismiss;

    const LEFT: f32 = 40.0;
    const TOP: f32 = 30.0;
    const WIDTH: f32 = 332.0;
    /// Slots of the points of `curve`: not in frequency order, with empty slots between.
    const HIGH: usize = 1;
    const LOW: usize = 4;

    /// The graph `WIDTH` wide with its corner at (`LEFT`, `TOP`), in a column too low for it, over
    /// a mark; in an equalizer row of a mixer, whose keys it counts.
    struct Page {
        graph: Entity<GraphView>,
        focus: FocusHandle,
        mixer_keys: usize,
        resets: usize,
        /// Escapes that reached the mixer's surroundings.
        escapes: usize,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .key_context("MixerSection")
                .track_focus(&self.focus)
                .on_action(cx.listener(|this, _: &VolumeDown, _, _| this.mixer_keys += 1))
                .on_action(cx.listener(|this, _: &VolumeDownFine, _, _| this.mixer_keys += 1))
                .on_action(cx.listener(|this, _: &ResetVolume, _, _| this.resets += 1))
                .on_action(cx.listener(|this, _: &Dismiss, _, _| this.escapes += 1))
                .size_full()
                .pl(px(LEFT))
                .pt(px(TOP))
                .child(
                    div()
                        .key_context(EQUALIZER_CONTEXT)
                        .flex()
                        .flex_col()
                        .w(px(WIDTH))
                        .h(px(50.0))
                        .child(self.graph.clone())
                        .child(
                            div()
                                .flex_none()
                                .h(px(1.0))
                                .debug_selector(|| "under".into())
                                .id("under")
                                .on_drag((), |_, _, _, cx| cx.new(|_| gpui::Empty)),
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
        page: Entity<Page>,
        graph: Entity<GraphView>,
        events: Rc<RefCell<Vec<GraphEvent>>>,
        cx: &'a mut VisualTestContext,
    }

    impl Shown<'_> {
        fn new(cx: &mut TestAppContext) -> Shown<'_> {
            cx.update(gpui_component::init);
            cx.update(crate::ui::init);
            let escape = KeyBinding::new("escape", Dismiss, Some("MixerSection"));
            cx.update(|cx| cx.bind_keys([escape]));
            let (page, cx) = cx.add_window_view(|window, cx| Page {
                graph: cx.new(|cx| GraphView::new(curve(), window, cx)),
                focus: cx.focus_handle(),
                mixer_keys: 0,
                resets: 0,
                escapes: 0,
            });
            let graph = page.read_with(cx, |page, _| page.graph.clone());
            let events: Rc<RefCell<Vec<GraphEvent>>> = Rc::default();
            let heard = events.clone();
            cx.update(|window, cx| {
                window.activate_window();
                cx.subscribe(&graph, move |_, event, _| heard.borrow_mut().push(*event))
                    .detach();
            });
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            Shown {
                page,
                graph,
                events,
                cx,
            }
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

        fn tab(&mut self, forward: bool) {
            self.cx.update(|window, cx| {
                if forward {
                    window.focus_next(cx);
                } else {
                    window.focus_prev(cx);
                }
            });
            self.cx.run_until_parked();
        }

        /// The slot of the focused point.
        fn focused(&mut self) -> Option<usize> {
            let graph = self.graph.clone();
            self.cx.update(|window, cx| {
                let graph = graph.read(cx);
                graph
                    .focus
                    .iter()
                    .position(|focus| focus.is_focused(window))
            })
        }

        /// The accessibility node of the point in `slot`.
        fn node(&mut self, slot: usize) -> accesskit::Node {
            let graph = self.graph.clone();
            self.cx.update(|window, cx| {
                graph.update(cx, |graph, cx| {
                    let band = graph.curve.bands[slot].expect("a point");
                    let element = graph.point(slot, &band, window, cx);
                    let mut node = accesskit::Node::new(element.a11y_role().expect("a role"));
                    element.write_a11y_info(&mut node);
                    node
                })
            })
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

    #[test]
    fn the_painted_area_is_the_one_between_the_line_and_zero() {
        let peak = |hz, db| {
            Some(EqBand {
                kind: BandKind::Peak,
                hz,
                db,
                q: 1.0,
            })
        };
        let mut curve = EqCurve::flat();
        let area_of = |curve: &EqCurve| area_path(&graph::curve_line(curve, &plot()), &plot());
        assert!(area_of(&curve).is_none(), "flat");
        for (hz, db) in [(100.0, 9.0), (1000.0, -9.0), (8000.0, 6.0)] {
            let slot = curve.bands.iter().position(Option::is_none);
            curve.bands[slot.expect("a free slot")] = peak(hz, db);
            let zero = plot().y(0.0);
            let wanted: f32 = graph::curve_line(&curve, &plot())
                .windows(2)
                .map(|pair| {
                    let (a, b) = (pair[0].1 - zero, pair[1].1 - zero);
                    let height = if a * b < 0.0 {
                        (a * a + b * b) / (a - b).abs()
                    } else {
                        (a + b).abs()
                    };
                    (pair[1].0 - pair[0].0) * height / 2.0
                })
                .sum();
            let path = area_of(&curve).expect("an area");
            let painted: f32 = path
                .vertices
                .chunks(3)
                .map(|corners| {
                    let [a, b, c] = [0, 1, 2].map(|corner| {
                        let at = corners[corner].xy_position;
                        (f32::from(at.x), f32::from(at.y))
                    });
                    ((b.0 - a.0) * (c.1 - a.1) - (c.0 - a.0) * (b.1 - a.1)).abs() / 2.0
                })
                .sum();
            assert!(wanted > 100.0);
            assert!(
                (painted - wanted).abs() < wanted * 0.01,
                "{painted} is not {wanted}"
            );
        }
    }

    #[gpui::test]
    fn it_keeps_its_height_in_a_column_that_is_too_low(cx: &mut TestAppContext) {
        let shown = Shown::new(cx);
        let under = shown.cx.debug_bounds("under").expect("the mark is drawn");
        assert_eq!(f32::from(under.origin.y), TOP + GRAPH_BODY_HEIGHT);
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

    /// The curve after the point in `LOW`, pressed at `start`, is dragged to `at`.
    fn low_dragged(start: (f32, f32), at: (f32, f32)) -> EqCurve {
        let (x, y) = handle(&curve(), LOW);
        let grab = Grab {
            slot: LOW,
            offset: (x - start.0, y - start.1),
        };
        graph::drag(&curve(), &plot(), grab, at)
    }

    /// A place on the handle in `LOW` in whole pixels, so distances from it are exact.
    fn low_press() -> (f32, f32) {
        let (x, y) = handle(&curve(), LOW);
        (x.round() + 3.0, y.round() - 2.0)
    }

    #[gpui::test]
    fn a_click_that_slips_up_to_the_threshold_moves_no_point(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let start = low_press();
        for (dx, dy) in [
            (0.0, 0.0),
            (1.0, 0.0),
            (-1.0, 0.0),
            (2.0, 0.0),
            (-2.0, 0.0),
            (0.0, 1.0),
            (0.0, 2.0),
            (0.0, -2.0),
            (1.0, 1.0),
            (-1.25, 1.5),
        ] {
            shown.select(None);
            shown.down(start, MouseButton::Left);
            let at = (start.0 + dx, start.1 + dy);
            shown.drag(at);
            assert!(shown.dragging(), "still a press");
            shown.up(at, MouseButton::Left);
            assert_eq!(
                shown.events(),
                [GraphEvent::Selected(Some(LOW))],
                "{dx}, {dy}"
            );
            assert_eq!(shown.curve(), curve(), "{dx}, {dy}");
            assert!(!shown.dragging());
        }
    }

    #[gpui::test]
    fn a_click_that_slips_on_a_presets_curve_reports_no_curve(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let preset = graph::points_of_sliders(EqPreset::Rock.gains());
        shown.start(preset);
        for slot in graph::by_frequency(&preset) {
            let (x, y) = handle(&preset, slot);
            let start = (x.round(), y.round());
            shown.down(start, MouseButton::Left);
            shown.drag((start.0 + 1.0, start.1 + 1.0));
            shown.up((start.0 + 1.0, start.1 + 1.0), MouseButton::Left);
            assert_eq!(shown.events(), [GraphEvent::Selected(Some(slot))]);
            assert_eq!(shown.curve(), preset);
        }
    }

    #[gpui::test]
    fn just_over_the_threshold_the_point_goes_to_the_mouse(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let start = low_press();
        for (dx, dy) in [
            (2.25, 0.0),
            (-2.25, 0.0),
            (0.0, 2.25),
            (0.0, -2.25),
            // Neither axis alone is over it.
            (1.5, 1.5),
            (-1.5, -1.5),
        ] {
            shown.start(curve());
            shown.down(start, MouseButton::Left);
            shown.events();
            let at = (start.0 + dx, start.1 + dy);
            let first = low_dragged(start, at);
            assert_ne!(first, curve(), "{dx}, {dy}");
            shown.drag(at);
            assert_eq!(shown.events(), [GraphEvent::Dragged(first)], "{dx}, {dy}");
            shown.up(at, MouseButton::Left);
            assert_eq!(shown.events(), [GraphEvent::DragEnded(first)]);
        }
    }

    #[gpui::test]
    fn a_drag_begun_follows_the_mouse_back_near_its_press(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let start = low_press();
        shown.down(start, MouseButton::Left);
        shown.drag((start.0 + 30.0, start.1));
        shown.events();
        let near = (start.0 + 1.0, start.1);
        shown.drag(near);
        let last = low_dragged(start, near);
        assert_ne!(last, curve());
        assert_eq!(shown.events(), [GraphEvent::Dragged(last)]);

        // The next press has a threshold of its own.
        shown.up(near, MouseButton::Left);
        shown.down(near, MouseButton::Left);
        shown.events();
        shown.drag((near.0 + 1.0, near.1));
        assert_eq!(shown.events(), []);
        assert_eq!(shown.curve(), last);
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

    /// The ways a drag ends whose release the window did not hear.
    #[derive(Clone, Copy, Debug)]
    enum Unheard {
        Background,
        Move,
        Press,
    }

    impl Shown<'_> {
        fn end_unheard(&mut self, way: Unheard) {
            // An empty place, which takes no other point.
            let empty = (plot().x(1000.0), plot().y(12.0));
            match way {
                Unheard::Background => self.cx.deactivate_window(),
                Unheard::Move => self.move_with(empty, None),
                Unheard::Press => self.down(empty, MouseButton::Left),
            }
            assert!(!self.dragging(), "{way:?}");
        }

        /// The curves reported since the last call.
        fn reported(&mut self) -> Vec<GraphEvent> {
            let mut events = self.events();
            events.retain(|event| !matches!(event, GraphEvent::Selected(_)));
            events
        }

        fn activate(&mut self) {
            self.cx.update(|window, _| window.activate_window());
            self.cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn a_drag_whose_release_is_not_heard_is_saved_when_nothing_newer_came(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let start = low_press();
        for way in [Unheard::Background, Unheard::Move, Unheard::Press] {
            // What came during the drag: nothing, a curve before its last change, its own echo.
            for came in ["nothing", "older", "echo"] {
                shown.start(curve());
                shown.down(start, MouseButton::Left);
                shown.drag((start.0 + 30.0, start.1));
                if came == "older" {
                    shown.set(|graph, cx| graph.set_curve(other_curve(), cx));
                }
                let at = (start.0 + 60.0, start.1);
                shown.drag(at);
                let last = low_dragged(start, at);
                if came == "echo" {
                    shown.set(|graph, cx| graph.set_curve(last, cx));
                }
                shown.events();
                shown.end_unheard(way);
                assert_eq!(
                    shown.reported(),
                    [GraphEvent::DragEnded(last)],
                    "{way:?}, {came}"
                );
                assert_eq!(shown.curve(), last);

                shown.activate();
                shown.drag((start.0 + 90.0, start.1));
                shown.up((start.0 + 90.0, start.1), MouseButton::Left);
                assert_eq!(shown.reported(), [], "it ended once");
                assert_eq!(shown.curve(), last);
            }
        }
    }

    #[gpui::test]
    fn a_newer_curve_wins_over_a_drag_whose_release_is_not_heard(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let start = low_press();
        for way in [Unheard::Background, Unheard::Move, Unheard::Press] {
            for moved in [true, false] {
                shown.start(curve());
                shown.down(start, MouseButton::Left);
                if moved {
                    shown.drag((start.0 + 30.0, start.1));
                }
                shown.set(|graph, cx| graph.set_curve(other_curve(), cx));
                shown.events();
                shown.end_unheard(way);
                assert_eq!(shown.reported(), [], "{way:?}, moved: {moved}");
                assert_eq!(shown.curve(), other_curve(), "{way:?}, moved: {moved}");
                shown.activate();
                shown.up(start, MouseButton::Left);
                assert_eq!(shown.reported(), []);
                assert_eq!(shown.curve(), other_curve());
            }
        }
    }

    #[gpui::test]
    fn only_going_to_the_background_ends_a_drag(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let start = low_press();
        shown.cx.deactivate_window();
        shown.down(start, MouseButton::Left);
        shown.drag((start.0 + 30.0, start.1));
        shown.events();
        shown.activate();
        assert!(shown.dragging(), "the press itself activates the window");
        assert_eq!(shown.events(), []);
        shown.up((start.0 + 30.0, start.1), MouseButton::Left);
        let last = shown.curve();
        assert_eq!(shown.events(), [GraphEvent::DragEnded(last)]);
        shown.cx.deactivate_window();
        assert_eq!(shown.events(), [], "no drag to end");
    }

    #[gpui::test]
    fn a_width_drag_ends_in_the_background_as_a_points_does(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        for came in ["nothing", "older", "echo", "newer"] {
            shown.start(curve());
            shown.select(Some(LOW));
            shown.draw();
            let at = shown.width_at(0.5);
            shown.down(at, MouseButton::Left);
            let at = shown.width_at(0.7);
            shown.drag(at);
            if came == "older" {
                shown.set(|graph, cx| graph.set_curve(other_curve(), cx));
            }
            let at = shown.width_at(0.9);
            shown.drag(at);
            let last = shown.curve();
            assert_ne!(last, curve());
            // The service keeps the width rounded.
            let echo = EqPoints::from_curve(&last).curve();
            assert_ne!(echo, last);
            match came {
                "echo" => shown.set(|graph, cx| graph.set_curve(echo, cx)),
                "newer" => shown.set(|graph, cx| graph.set_curve(other_curve(), cx)),
                _ => {}
            }
            shown.events();
            shown.cx.deactivate_window();
            if came == "newer" {
                assert_eq!(shown.events(), []);
                assert_eq!(shown.curve(), other_curve());
            } else {
                assert_eq!(shown.events(), [GraphEvent::DragEnded(last)], "{came}");
                assert_eq!(shown.curve(), last);
            }
            shown.activate();
            let end = shown.width_at(0.9);
            shown.up(end, MouseButton::Left);
            assert_eq!(shown.events(), []);
        }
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

    /// `curve()` with the points in more slots, out of frequency order.
    fn four_points() -> EqCurve {
        let mut curve = curve();
        curve.bands[0] = peak(900.0, 0.0);
        curve.bands[9] = peak(50.0, 1.0);
        curve
    }

    #[gpui::test]
    fn tab_goes_through_the_points_by_frequency(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        shown.set(|graph, cx| graph.set_curve(four_points(), cx));
        assert_eq!(shown.focused(), None);
        let order = [9, LOW, 0, HIGH];
        for slot in order {
            shown.tab(true);
            assert_eq!(shown.focused(), Some(slot));
            assert_eq!(shown.events(), [GraphEvent::Selected(Some(slot))]);
            assert_eq!(shown.selected(), Some(slot));
        }
        shown.tab(true);
        assert!(shown.add_focused(), "then the buttons");
        assert_eq!(shown.selected(), Some(HIGH), "still, for the buttons");
        // "Remove point", the kinds and the width.
        for _ in 0..2 + KINDS.len() {
            shown.tab(true);
            assert!(!shown.add_focused() && shown.focused().is_none());
        }
        shown.tab(true);
        assert_eq!(shown.focused(), Some(9), "round again");
        // Over the width, the kinds, the two buttons and the last point.
        for _ in 0..KINDS.len() + 5 {
            shown.tab(false);
        }
        assert_eq!(shown.focused(), Some(0), "backwards over the buttons");
        shown.tab(true);
        assert_eq!(shown.focused(), Some(HIGH));
        shown.tab(false);
        assert_eq!(shown.focused(), Some(0));
        assert_eq!(shown.curve(), four_points(), "Tab moves no point");
    }

    #[gpui::test]
    fn the_ring_goes_round_the_whole_handle(cx: &mut TestAppContext) {
        let shown = Shown::new(cx);
        for name in ["point-1", "point-4"] {
            let size = shown.cx.debug_bounds(name).expect("drawn").size;
            for across in [f32::from(size.width), f32::from(size.height)] {
                let inside = across / 2.0 - STROKE;
                assert!(inside > HANDLE_RADIUS, "{name}: {across} across");
            }
        }
    }

    #[gpui::test]
    fn only_the_focused_point_shows_the_focus_ring(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        shown.set(|graph, cx| graph.set_selected(Some(HIGH), cx));
        shown.tab(true);
        let graph = shown.graph.clone();
        let ringed = [LOW, HIGH].map(|slot| {
            shown.cx.update(|window, cx| {
                graph.update(cx, |graph, cx| {
                    let band = graph.curve.bands[slot].expect("a point");
                    let mut element = graph.point(slot, &band, window, cx);
                    element.style().border_color == Some(cx.theme().ring)
                })
            })
        });
        assert_eq!(ringed, [true, false]);
    }

    #[gpui::test]
    fn the_focus_on_the_selected_point_reports_nothing(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        shown.set(|graph, cx| graph.set_selected(Some(LOW), cx));
        shown.tab(true);
        assert_eq!(shown.focused(), Some(LOW));
        assert_eq!(shown.events(), []);
    }

    #[gpui::test]
    fn the_focus_stays_with_a_point_that_crosses_another(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let mut near = curve();
        near.bands[LOW] = peak(3900.0, 3.0);
        shown.set(|graph, cx| graph.set_curve(near, cx));
        shown.tab(true);
        shown.cx.simulate_keystrokes("right");
        let order = graph::by_frequency(&shown.curve());
        assert_eq!(order, [HIGH, LOW], "they crossed");
        assert_eq!(shown.focused(), Some(LOW));
        shown.tab(false);
        assert_eq!(shown.focused(), Some(HIGH), "the new neighbour below");
    }

    #[gpui::test]
    fn a_press_gives_its_point_the_focus(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        // Two handles that overlap: the press on the selected one takes it, whichever is on top.
        let mut close = curve();
        close.bands[HIGH] = peak(210.0, 3.0);
        shown.set(|graph, cx| graph.set_curve(close, cx));
        for slot in [LOW, HIGH] {
            shown.set(|graph, cx| graph.set_selected(Some(slot), cx));
            let at = handle(&close, slot);
            shown.down(at, MouseButton::Left);
            shown.up(at, MouseButton::Left);
            assert_eq!(shown.focused(), Some(slot));
            assert_eq!(shown.events(), [], "it was selected already");
        }
        let other = handle(&close, LOW);
        shown.down(other, MouseButton::Right);
        assert_eq!(shown.focused(), Some(HIGH), "only the left button");
    }

    #[gpui::test]
    fn an_arrow_moves_the_focused_point_one_step(cx: &mut TestAppContext) {
        for (keys, way, large) in [
            ("left", Nudge::Left, false),
            ("right", Nudge::Right, false),
            ("up", Nudge::Up, false),
            ("down", Nudge::Down, false),
            ("shift-left", Nudge::Left, true),
            ("shift-right", Nudge::Right, true),
            ("shift-up", Nudge::Up, true),
            ("shift-down", Nudge::Down, true),
        ] {
            let mut shown = Shown::new(cx);
            shown.tab(true);
            shown.events();
            let once = graph::nudge(&curve(), LOW, way, large);
            let twice = graph::nudge(&once, LOW, way, large);
            assert!(once != curve() && twice != once, "{keys}");
            for next in [once, twice] {
                shown.cx.simulate_keystrokes(keys);
                assert_eq!(shown.events(), [GraphEvent::DragEnded(next)], "{keys}");
                assert_eq!(shown.curve(), next, "{keys}");
            }
        }
    }

    #[gpui::test]
    fn arrows_change_frequency_sideways_and_gain_up_and_down(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        shown.tab(true);
        for (keys, hz, db) in [
            ("up", 200.0, 3.5),
            ("down", 200.0, 3.0),
            ("right", 212.0, 3.0),
            ("left", 200.0, 3.0),
        ] {
            shown.cx.simulate_keystrokes(keys);
            assert_eq!(shown.curve().bands[LOW], peak(hz, db), "{keys}");
            assert_eq!(shown.curve().bands[HIGH], curve().bands[HIGH]);
        }
    }

    #[gpui::test]
    fn an_arrow_at_a_limit_stops_there_and_reports_nothing(cx: &mut TestAppContext) {
        for (keys, near, limit) in [
            ("left", peak(20.5, 0.0), peak(20.0, 0.0)),
            ("right", peak(19_900.0, 0.0), peak(20_000.0, 0.0)),
            ("up", peak(500.0, 11.5), peak(500.0, 12.0)),
            ("down", peak(500.0, -11.5), peak(500.0, -12.0)),
        ] {
            let mut shown = Shown::new(cx);
            let mut start = EqCurve::default();
            start.bands[LOW] = near;
            shown.set(|graph, cx| graph.set_curve(start, cx));
            shown.tab(true);
            shown.events();
            shown.cx.simulate_keystrokes(keys);
            assert_eq!(shown.curve().bands[LOW], limit, "{keys}");
            assert_eq!(shown.events().len(), 1, "the last step, cut short");
            shown.cx.simulate_keystrokes(keys);
            assert_eq!(shown.curve().bands[LOW], limit, "{keys}");
            assert_eq!(shown.events(), [], "{keys}: nothing to save");
        }
    }

    #[gpui::test]
    fn the_mixer_hears_no_arrow_of_a_focused_point(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let keys = |shown: &mut Shown| shown.page.read_with(shown.cx, |page, _| page.mixer_keys);
        let page = shown.page.read_with(shown.cx, |page, _| page.focus.clone());
        shown.cx.update(|window, cx| window.focus(&page, cx));
        shown.cx.simulate_keystrokes("left shift-left");
        assert_eq!(keys(&mut shown), 2, "the mixer has the focus");
        assert_eq!(shown.curve(), curve());

        // At the limit too, where the point does not move.
        let mut start = EqCurve::default();
        start.bands[LOW] = peak(21.0, 0.0);
        shown.set(|graph, cx| graph.set_curve(start, cx));
        shown.tab(true);
        shown.cx.simulate_keystrokes("left left shift-left");
        assert_eq!(shown.curve().bands[LOW], peak(20.0, 0.0));
        assert_eq!(keys(&mut shown), 2);
    }

    #[gpui::test]
    fn an_arrow_during_a_drag_changes_nothing(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let (x, y) = handle(&curve(), LOW);
        shown.down((x, y), MouseButton::Left);
        shown.events();
        shown.cx.simulate_keystrokes("up left");
        assert_eq!(shown.curve(), curve(), "pressed, not moved yet");
        shown.drag((x + 30.0, y));
        let dragged = shown.curve();
        shown.events();
        shown.cx.simulate_keystrokes("up left");
        assert_eq!(shown.curve(), dragged);
        assert_eq!(shown.events(), []);
        assert!(shown.dragging());

        shown.up((x + 30.0, y), MouseButton::Left);
        assert_eq!(shown.events(), [GraphEvent::DragEnded(dragged)]);
        shown.cx.simulate_keystrokes("up");
        let next = graph::nudge(&dragged, LOW, Nudge::Up, false);
        assert_eq!(shown.events(), [GraphEvent::DragEnded(next)]);
    }

    #[gpui::test]
    fn an_arrow_selects_the_focused_point_again(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        shown.tab(true);
        shown.set(|graph, cx| graph.set_selected(None, cx));
        assert_eq!(shown.focused(), Some(LOW));
        shown.events();
        shown.cx.simulate_keystrokes("up");
        let next = graph::nudge(&curve(), LOW, Nudge::Up, false);
        assert_eq!(
            shown.events(),
            [GraphEvent::Selected(Some(LOW)), GraphEvent::DragEnded(next)]
        );
    }

    #[gpui::test]
    fn disabled_it_has_no_tab_stop_and_takes_no_key(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        shown.set(|graph, cx| graph.set_disabled(true, cx));
        shown.tab(true);
        assert_eq!(shown.focused(), None);
        assert_eq!(shown.events(), []);

        shown.set(|graph, cx| graph.set_disabled(false, cx));
        shown.tab(true);
        assert_eq!(shown.focused(), Some(LOW));
        shown.events();
        shown.set(|graph, cx| graph.set_disabled(true, cx));
        shown.cx.simulate_keystrokes("up right");
        assert_eq!(shown.curve(), curve(), "disabled while it had the focus");
        assert_eq!(shown.events(), []);
    }

    #[gpui::test]
    fn a_tab_stop_lies_on_its_handle(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let mut ends = curve();
        ends.bands[HIGH] = peak(20_000.0, 12.0);
        ends.bands[LOW] = peak(20.0, -12.0);
        for curve in [curve(), ends] {
            shown.set(|graph, cx| graph.set_curve(curve, cx));
            for (slot, name) in [(HIGH, "point-1"), (LOW, "point-4")] {
                let centre = shown.cx.debug_bounds(name).expect("drawn").center();
                let (x, y) = handle(&curve, slot);
                assert!((f32::from(centre.x) - x).abs() <= 0.5, "{name}: {centre:?}");
                assert!((f32::from(centre.y) - y).abs() <= 0.5, "{name}: {centre:?}");
            }
        }
    }

    #[gpui::test]
    fn a_point_tells_its_name_and_gain(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        for (slot, name, db) in [
            (HIGH, "Point 2, Peak, 4 kHz, −6 dB", -6.0),
            (LOW, "Point 1, Peak, 200 Hz, +3 dB", 3.0),
        ] {
            let node = shown.node(slot);
            assert_eq!(node.role(), Role::Slider);
            assert_eq!(node.label(), Some(name));
            assert_eq!(node.numeric_value(), Some(db));
            assert_eq!(node.min_numeric_value(), Some(-12.0));
            assert_eq!(node.max_numeric_value(), Some(12.0));
        }
        shown.tab(true);
        shown.cx.simulate_keystrokes("up");
        let node = shown.node(LOW);
        assert_eq!(node.label(), Some("Point 1, Peak, 200 Hz, +3.5 dB"));
        assert_eq!(node.numeric_value(), Some(3.5));
    }

    #[test]
    fn each_kind_has_its_own_name() {
        let mut curve = curve();
        let mut name = |kind| {
            curve.bands[LOW].as_mut().expect("a point").kind = kind;
            point_name(&curve, LOW).expect("a name")
        };
        assert_eq!(
            name(BandKind::LowShelf),
            "Point 1, Low shelf, 200 Hz, +3 dB"
        );
        assert_eq!(
            name(BandKind::HighShelf),
            "Point 1, High shelf, 200 Hz, +3 dB"
        );
        assert_eq!(point_name(&curve, 0), None, "empty slot");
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

    #[test]
    fn the_ring_and_its_handle_share_a_centre_on_the_pixels_of_every_scale() {
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0] {
            let apart = (RING_RADIUS - HANDLE_RADIUS) * scale;
            assert_eq!(
                apart.fract(),
                0.0,
                "{scale}: the edges are {apart} px apart"
            );
            let ring = 2.0 * RING_RADIUS * scale;
            assert_eq!(ring.fract(), 0.0, "{scale}: the ring is {ring} px wide");
        }
        // The ring's edge and the handle's leave a gap between them.
        const { assert!(RING_RADIUS - HANDLE_RADIUS > STROKE) };
    }

    /// A curve with points in the first `count` slots, 100 Hz apart.
    fn filled(count: usize) -> EqCurve {
        let mut curve = EqCurve::default();
        for (slot, band) in curve.bands.iter_mut().take(count).enumerate() {
            *band = peak(100.0 * (slot + 1) as f32, 3.0);
        }
        curve
    }

    impl Shown<'_> {
        /// The curve set by the owner, with nothing reported yet.
        fn start(&mut self, curve: EqCurve) {
            self.set(|graph, cx| graph.set_curve(curve, cx));
            self.cx.update(|window, cx| window.draw(cx).clear(cx));
            self.events();
        }

        fn click(&mut self, id: &'static str) {
            let bounds = self.cx.debug_bounds(id).expect(id);
            self.cx.simulate_click(bounds.center(), Modifiers::none());
        }

        /// The `clicks`th press in a row at (`x`, `y`), and its release.
        fn click_at(&mut self, (x, y): (f32, f32), clicks: usize) {
            let position = point(px(x), px(y));
            self.cx.simulate_event(MouseDownEvent {
                position,
                button: MouseButton::Left,
                modifiers: Modifiers::none(),
                click_count: clicks,
                first_mouse: false,
            });
            self.up((x, y), MouseButton::Left);
        }

        fn double_click(&mut self, at: (f32, f32)) {
            self.click_at(at, 1);
            self.click_at(at, 2);
        }

        fn add_focused(&mut self) -> bool {
            let focus = self
                .graph
                .read_with(self.cx, |graph, _| graph.add_focus.clone());
            self.cx.update(|window, _| focus.is_focused(window))
        }

        fn focus(&mut self, slot: usize) {
            let focus = self
                .graph
                .read_with(self.cx, |graph, _| graph.focus[slot].clone());
            self.cx.update(|window, cx| window.focus(&focus, cx));
            self.cx.run_until_parked();
            self.events();
        }

        fn mixer_resets(&mut self) -> usize {
            self.page.read_with(self.cx, |page, _| page.resets)
        }
    }

    #[gpui::test]
    fn add_point_selects_and_focuses_a_flat_point_until_the_curve_is_full(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        for count in [0, 5, BANDS - 1] {
            let before = filled(count);
            shown.start(before);
            shown.set(|graph, cx| graph.set_selected(None, cx));
            shown.click("eq-add-point");
            let (next, slot) = graph::add(&before, graph::free_hz(&before), 0.0).expect("room");
            assert_eq!(slot, count);
            assert_eq!(next.bands[slot].map(|band| band.db), Some(0.0));
            assert_eq!(shown.curve(), next, "{count} points before");
            assert_eq!(
                shown.events(),
                [
                    GraphEvent::Selected(Some(slot)),
                    GraphEvent::DragEnded(next)
                ]
            );
            assert_eq!(shown.selected(), Some(slot));
            assert_eq!(shown.focused(), Some(slot));
        }
        let full = shown.curve();
        assert!(full.bands.iter().all(Option::is_some));
        shown.click("eq-add-point");
        shown.double_click((plot().x(8000.0), plot().y(-12.0)));
        shown
            .graph
            .update_in(shown.cx, |graph, window, cx| graph.add(window, cx));
        assert_eq!(shown.curve(), full, "no eleventh point");
        let last = *graph::by_frequency(&full).last().expect("points");
        shown.focus(last);
        // The focus selects the point after its frame is drawn.
        shown.cx.update(|window, cx| window.draw(cx).clear(cx));
        shown.tab(true);
        assert!(shown.focused().is_none() && !shown.add_focused(), "off");
        assert_eq!(no_room(&filled(BANDS - 1)), None);
        let reason = no_room(&full).expect("a reason");
        assert!(reason.contains("10") && !reason.contains('%'), "{reason}");
        assert!(
            !shown
                .events()
                .iter()
                .any(|event| matches!(event, GraphEvent::DragEnded(_)))
        );
    }

    #[gpui::test]
    fn remove_point_hands_over_to_the_neighbour(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        // By frequency: slots 0, 1, 2.
        for (slot, wanted) in [(0, 1), (1, 2), (2, 1)] {
            let before = filled(3);
            shown.start(before);
            shown.set(|graph, cx| graph.set_selected(Some(slot), cx));
            shown.click("eq-remove-point");
            let next = graph::remove(&before, slot);
            assert_eq!(shown.curve(), next);
            assert_eq!(
                shown.events(),
                [
                    GraphEvent::Selected(Some(wanted)),
                    GraphEvent::DragEnded(next)
                ],
                "slot {slot}"
            );
            assert_eq!(shown.selected(), Some(wanted));
            assert_eq!(shown.focused(), Some(wanted));
        }
        shown.start(filled(1));
        shown.set(|graph, cx| graph.set_selected(Some(0), cx));
        shown.click("eq-remove-point");
        assert_eq!(shown.curve(), EqCurve::default());
        assert_eq!(shown.selected(), None);
        assert_eq!(shown.focused(), None);
        assert!(shown.add_focused(), "none is left");
    }

    #[gpui::test]
    fn without_a_selected_point_there_is_nothing_to_remove(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        // Off, it is no Tab stop: from the point above, over "Add point", round to the first.
        shown.focus(HIGH);
        shown.set(|graph, cx| graph.set_selected(None, cx));
        shown.tab(true);
        assert!(shown.add_focused());
        shown.tab(true);
        assert_eq!(shown.focused(), Some(LOW));
        shown.set(|graph, cx| graph.set_selected(None, cx));
        shown.events();
        let place = shown.cx.debug_bounds("eq-remove-point").expect("shown");
        shown.click("eq-remove-point");
        assert_eq!(shown.curve(), curve());
        assert_eq!(shown.events(), []);
        shown.set(|graph, cx| graph.set_selected(Some(LOW), cx));
        assert_eq!(shown.cx.debug_bounds("eq-remove-point"), Some(place));
        shown.set(|graph, cx| graph.set_disabled(true, cx));
        shown.click("eq-remove-point");
        shown.click("eq-add-point");
        assert_eq!(shown.curve(), curve(), "disabled");
        assert_eq!(shown.events(), []);
    }

    #[gpui::test]
    fn without_a_selected_point_remove_point_has_a_tooltip(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let tips = Rc::new(RefCell::new(0));
        let made = tips.clone();
        cx.update(|cx| {
            cx.observe_new::<Tooltip>(move |_, _, _| *made.borrow_mut() += 1)
                .detach()
        });
        let shown = Rc::new(RefCell::new(None));
        let graph = shown.clone();
        // Only a window with the library's root shows a button's tooltip.
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| GraphView::new(curve(), window, cx));
            *graph.borrow_mut() = Some(view.clone());
            gpui_component::Root::new(view, window, cx)
        });
        let graph = shown.take().expect("made with its window");
        let empty_slot = 0;
        for (slot, wanted) in [(None, 1), (Some(LOW), 0), (Some(empty_slot), 1)] {
            graph.update(cx, |graph, cx| graph.set_selected(slot, cx));
            cx.simulate_mouse_move(point(px(1.0), px(1.0)), None, Modifiers::none());
            cx.run_until_parked();
            tips.take();
            let button = cx.debug_bounds("eq-remove-point").expect("shown");
            cx.simulate_mouse_move(button.center(), None, Modifiers::none());
            cx.background_executor.advance_clock(Duration::from_secs(2));
            cx.run_until_parked();
            assert_eq!(tips.take(), wanted, "{slot:?}");
        }
    }

    #[gpui::test]
    fn a_double_click_adds_on_an_empty_place_of_the_plot_only(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let empty = (plot().x(1000.0), plot().y(6.0));
        shown.click_at(empty, 1);
        assert_eq!(shown.events(), [], "one click");
        shown.click_at(empty, 2);
        let (next, slot) = graph::add_at(&curve(), &plot(), empty).expect("room");
        assert_eq!(
            shown.events(),
            [
                GraphEvent::Selected(Some(slot)),
                GraphEvent::DragEnded(next)
            ]
        );
        assert_eq!(shown.focused(), Some(slot));
        assert!(!shown.dragging());
        shown.click_at(empty, 3);
        assert_eq!(shown.curve(), next, "a third click takes the new point");

        shown.start(curve());
        shown.double_click(handle(&curve(), HIGH));
        assert_eq!(shown.curve(), curve(), "on a point");
        assert_eq!(shown.events(), [GraphEvent::Selected(Some(HIGH))]);

        // On the scale and on the frequency labels.
        shown.double_click((LEFT + 5.0, empty.1));
        shown.double_click((empty.0, TOP + PLOT_HEIGHT + 5.0));
        assert_eq!(shown.curve(), curve());
        let edge = (plot().left, plot().top + PLOT_HEIGHT);
        shown.double_click(edge);
        let corner = graph::add_at(&curve(), &plot(), edge).expect("room").0;
        assert_eq!(shown.curve(), corner, "the plot's corner");
    }

    #[gpui::test]
    fn a_press_after_a_drag_is_no_double_click(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let from = handle(&curve(), LOW);
        shown.down(from, MouseButton::Left);
        shown.drag((from.0 + 80.0, from.1));
        shown.up((from.0 + 80.0, from.1), MouseButton::Left);
        let dragged = shown.curve();
        shown.events();
        shown.click_at(from, 2);
        assert_eq!(shown.curve(), dragged, "the first click was the drag");
        shown.click_at(from, 1);
        shown.click_at(from, 2);
        assert_ne!(shown.curve(), dragged);
    }

    #[gpui::test]
    fn delete_and_backspace_remove_the_focused_point_only(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        for key in ["delete", "backspace"] {
            shown.start(filled(2));
            shown.focus(0);
            shown.press_key(key);
            assert_eq!(shown.curve(), graph::remove(&filled(2), 0), "{key}");
            assert_eq!(shown.focused(), Some(1));
            assert_eq!(shown.mixer_resets(), 0);
            shown.press_key(key);
            assert_eq!(shown.curve(), EqCurve::default(), "a new press");
            assert!(shown.add_focused());
            shown.press_key(key);
            assert_eq!(shown.mixer_resets(), 0, "{key} on an empty graph");
            assert_eq!(shown.curve(), EqCurve::default());
        }

        // The mouse holds a point.
        shown.start(curve());
        let at = handle(&curve(), LOW);
        shown.down(at, MouseButton::Left);
        shown.press_key("backspace");
        assert_eq!(shown.curve(), curve());
        shown.up(at, MouseButton::Left);

        // Keys that are others with a modifier.
        shown.focus(LOW);
        for key in ["shift-delete", "alt-backspace"] {
            shown.press_key(key);
            assert_eq!(shown.curve(), curve(), "{key}");
        }

        // On a button beside points, and outside the graph.
        let add = shown
            .graph
            .read_with(shown.cx, |graph, _| graph.add_focus.clone());
        let page = shown.page.read_with(shown.cx, |page, _| page.focus.clone());
        for (resets, focus) in [(0, add), (1, page)] {
            shown.cx.update(|window, cx| window.focus(&focus, cx));
            shown.cx.simulate_keystrokes("delete backspace");
            assert_eq!(shown.mixer_resets(), resets);
            assert_eq!(shown.curve(), curve());
        }
    }

    impl Shown<'_> {
        /// `key` goes down, or repeats while it `is_held`, and a frame.
        fn key_down(&mut self, key: &'static str, is_held: bool) {
            self.cx.simulate_event(KeyDownEvent {
                keystroke: Keystroke::parse(key).unwrap(),
                is_held,
                prefer_character_input: false,
            });
            self.draw();
        }

        fn wait(&mut self, time: Duration) {
            self.cx.background_executor.advance_clock(time);
        }
    }

    #[gpui::test]
    fn a_held_key_removes_one_point(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        for key in ["delete", "backspace"] {
            // On macOS and X11 a repeat does not say that it is one. The waits before the first
            // one: a usual delay, the longest of macOS and GNOME, the longest of KDE.
            for (told, delay) in [
                (true, 660),
                (false, 660),
                (false, 2000),
                (false, 5000),
                (true, 60_000),
            ] {
                shown.start(filled(4));
                shown.focus(1);
                shown.draw();
                shown.key_down(key, false);
                let one = graph::remove(&filled(4), 1);
                assert_eq!(shown.curve(), one, "{key}");
                shown.events();
                for wait in [delay, 30, 30, 30] {
                    shown.wait(Duration::from_millis(wait));
                    shown.key_down(key, told);
                }
                assert_eq!(shown.curve(), one, "{key} held, {delay} ms, told: {told}");
                assert_eq!(shown.events(), []);
                assert_eq!(shown.focused(), Some(2));

                shown.lift_key(key);
                shown.key_down(key, false);
                assert_eq!(shown.curve(), graph::remove(&one, 2), "a new press");
                shown.lift_key(key);
            }
        }
    }

    #[gpui::test]
    fn a_key_whose_release_was_missed_removes_again_after_the_repeat_gap(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        shown.start(filled(3));
        shown.focus(0);
        shown.draw();
        shown.key_down("delete", false);
        let one = graph::remove(&filled(3), 0);
        // Another key's release is not this one's.
        shown.lift_key("shift");
        shown.wait(REPEAT_GAP - Duration::from_millis(1));
        shown.key_down("delete", false);
        assert_eq!(shown.curve(), one, "just below the gap: a repeat");
        shown.wait(REPEAT_GAP);
        shown.key_down("delete", true);
        assert_eq!(shown.curve(), one, "a slow repeat that says it is one");
        shown.wait(REPEAT_GAP);
        shown.key_down("delete", false);
        assert_eq!(
            shown.curve(),
            graph::remove(&one, 1),
            "at the gap: a new press"
        );
    }

    #[gpui::test]
    fn a_press_after_a_heard_release_removes_at_once(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let gap = REPEAT_GAP.as_millis() as u64;
        for wait in [0, 1, gap - 1, gap, gap + 1] {
            shown.start(filled(3));
            shown.focus(0);
            shown.draw();
            shown.key_down("delete", false);
            shown.lift_key("delete");
            shown.wait(Duration::from_millis(wait));
            let one = graph::remove(&filled(3), 0);
            assert_eq!(shown.curve(), one);
            shown.key_down("delete", false);
            assert_eq!(shown.curve(), graph::remove(&one, 1), "{wait} ms");
            shown.lift_key("delete");
        }
    }

    #[gpui::test]
    fn a_focused_point_the_owner_takes_away_leaves_the_focus_on_add_point(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        shown.focus(LOW);
        let mut moved = curve();
        moved.bands[LOW] = peak(300.0, 1.0);
        shown.start(moved);
        assert_eq!(shown.focused(), Some(LOW), "the point is still there");
        shown.start(graph::remove(&curve(), LOW));
        assert_eq!(shown.focused(), None);
        assert!(shown.add_focused());

        let page = shown.page.read_with(shown.cx, |page, _| page.focus.clone());
        shown.cx.update(|window, cx| window.focus(&page, cx));
        shown.start(EqCurve::default());
        assert!(!shown.add_focused(), "the focus was elsewhere");
    }

    const KIND_IDS: [&str; 3] = ["eq-kind-peak", "eq-kind-low-shelf", "eq-kind-high-shelf"];

    impl Shown<'_> {
        /// `key` down and up: a button is pressed when it comes up.
        fn press_key(&mut self, key: &'static str) {
            self.cx.simulate_keystrokes(key);
            let keystroke = Keystroke::parse(key).unwrap();
            self.cx.simulate_event(KeyUpEvent { keystroke });
            self.cx.run_until_parked();
        }

        fn select(&mut self, slot: Option<usize>) {
            self.set(|graph, cx| graph.set_selected(slot, cx));
        }

        fn kinds(&mut self) -> Vec<BandKind> {
            let bands = self.curve().bands;
            bands.iter().flatten().map(|band| band.kind).collect()
        }
    }

    #[gpui::test]
    fn any_point_takes_any_kind_and_the_others_stay(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        // The only point, then the first, a middle and the last one by frequency.
        for (count, slot) in [(1, 0), (3, 0), (3, 1), (3, 2)] {
            shown.start(filled(count));
            shown.select(Some(slot));
            // From a peak to each shelf, from one shelf to the other and back to a peak.
            for (id, kind) in [
                ("eq-kind-low-shelf", BandKind::LowShelf),
                ("eq-kind-high-shelf", BandKind::HighShelf),
                ("eq-kind-peak", BandKind::Peak),
            ] {
                let next = graph::set_kind(&shown.curve(), slot, kind);
                shown.click(id);
                assert_eq!(shown.curve(), next, "{id}, point {slot} of {count}");
                assert_eq!(next.bands[slot].map(|band| band.kind), Some(kind));
                assert_eq!(shown.events(), [GraphEvent::DragEnded(next)]);
                assert_eq!(shown.selected(), Some(slot));
                shown.click(id);
                assert_eq!(shown.events(), [], "{id} is on already");
                for other in (0..count).filter(|&other| other != slot) {
                    assert_eq!(next.bands[other], filled(count).bands[other]);
                }
            }
        }
    }

    #[gpui::test]
    fn a_shelf_dragged_past_its_neighbour_stays_a_shelf(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        shown.select(Some(LOW));
        shown.click("eq-kind-low-shelf");
        let before = shown.curve();
        let from = handle(&before, LOW);
        let to = (handle(&before, HIGH).0 + 40.0, from.1);
        shown.down(from, MouseButton::Left);
        shown.drag(to);
        // Nor does a press under a drag change it.
        shown.set(|graph, cx| graph.set_kind(LOW, BandKind::Peak, cx));
        shown.up(to, MouseButton::Left);
        let after = shown.curve();
        assert_eq!(graph::by_frequency(&before), [LOW, HIGH]);
        assert_eq!(graph::by_frequency(&after), [HIGH, LOW]);
        assert_eq!(after.bands[LOW].map(|b| b.kind), Some(BandKind::LowShelf));
        assert_eq!(after.bands[HIGH], before.bands[HIGH]);
        shown.click("eq-kind-high-shelf");
        assert_eq!(shown.kinds(), [BandKind::Peak, BandKind::HighShelf]);
    }

    #[gpui::test]
    fn without_a_selected_point_there_is_no_kind_to_choose(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let places = KIND_IDS.map(|id| shown.cx.debug_bounds(id).expect("shown"));
        for (selected, disabled) in [(None, false), (Some(LOW), true)] {
            shown.select(selected);
            shown.set(|graph, cx| graph.set_disabled(disabled, cx));
            for id in KIND_IDS {
                shown.click(id);
            }
            assert_eq!((shown.curve(), shown.events()), (curve(), vec![]));
        }
        shown.set(|graph, cx| graph.set_disabled(false, cx));
        shown.select(Some(LOW));
        assert_eq!(
            KIND_IDS.map(|id| shown.cx.debug_bounds(id).expect("shown")),
            places,
            "in place"
        );
    }

    #[gpui::test]
    fn the_keyboard_sets_the_kind_and_stays_on_its_button(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        // The last point by frequency, then "Add point", "Remove point" and the kinds.
        shown.focus(HIGH);
        for _ in 0..4 {
            shown.tab(true);
        }
        for key in ["space", "enter"] {
            shown.start(curve());
            shown.press_key(key);
            assert_eq!(shown.kinds(), [BandKind::LowShelf, BandKind::Peak], "{key}");
            assert_eq!(shown.selected(), Some(HIGH));
        }
        shown.tab(true);
        shown.press_key("space");
        assert_eq!(shown.kinds(), [BandKind::HighShelf, BandKind::Peak]);
    }

    impl Shown<'_> {
        fn kind_focused(&mut self) -> bool {
            let graph = self.graph.clone();
            self.cx
                .update(|window, cx| graph.read(cx).kind_focus[0].is_focused(window))
        }

        /// The release of `key` alone, and a frame.
        fn lift_key(&mut self, key: &'static str) {
            let keystroke = Keystroke::parse(key).unwrap();
            self.cx.simulate_event(KeyUpEvent { keystroke });
            self.draw();
        }

        fn escapes(&mut self) -> usize {
            self.page.read_with(self.cx, |page, _| page.escapes)
        }
    }

    #[gpui::test]
    fn enter_on_a_point_goes_to_its_first_control_and_escape_back(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let mut curve = curve();
        curve.bands[2] = peak(900.0, 1.0);
        // As a shelf it would turn into a peak if Enter pressed the button it goes to.
        let curve = graph::set_kind(&curve, HIGH, BandKind::HighShelf);
        for slot in [LOW, 2, HIGH] {
            shown.start(curve);
            shown.focus(slot);
            shown.events();
            shown.press_key("enter");
            assert!(shown.kind_focused(), "slot {slot}");
            assert_eq!(shown.selected(), Some(slot));
            assert_eq!(shown.curve(), curve, "nothing pressed");
            // From each control but "Add point", also backwards to "Remove point".
            for (stops, forward) in [(0, true), (1, true), (2, true), (3, true), (1, false)] {
                for _ in 0..stops {
                    shown.tab(forward);
                }
                assert_eq!(shown.focused(), None);
                assert_eq!(shown.width_focused(), stops == 3);
                shown.press_key("escape");
                assert_eq!(shown.focused(), Some(slot), "{stops} on, {forward}");
                shown.press_key("enter");
            }
            assert_eq!(shown.events(), [], "no change and no other selection");
        }
        assert_eq!(shown.escapes(), 0);
    }

    #[gpui::test]
    fn enter_held_on_a_point_presses_no_button(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let curve = graph::set_kind(&curve(), HIGH, BandKind::HighShelf);
        shown.start(curve);
        shown.focus(HIGH);
        shown.draw();
        let down = |shown: &mut Shown, is_held| {
            shown.cx.simulate_event(KeyDownEvent {
                keystroke: Keystroke::parse("enter").unwrap(),
                is_held,
                prefer_character_input: false,
            });
            shown.draw();
        };
        for is_held in [false, true, true] {
            down(&mut shown, is_held);
        }
        shown.lift_key("enter");
        assert!(shown.kind_focused());
        assert_eq!(shown.curve(), curve);

        // Pressed there, a long press still counts once.
        for is_held in [false, true, true] {
            down(&mut shown, is_held);
        }
        assert_eq!(shown.curve(), curve, "not before the release");
        shown.lift_key("enter");
        let next = graph::set_kind(&curve, HIGH, BandKind::Peak);
        assert_eq!(shown.curve(), next);
        assert_eq!(shown.events().last(), Some(&GraphEvent::DragEnded(next)));
    }

    #[gpui::test]
    fn without_its_point_enter_and_escape_stay_with_the_mixer(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        shown.start(curve());
        shown.set(|graph, cx| graph.set_selected(None, cx));
        let page = shown.page.read_with(shown.cx, |page, _| page.focus.clone());
        shown.cx.update(|window, cx| window.focus(&page, cx));
        shown.draw();
        shown.press_key("enter");
        assert!(!shown.kind_focused());
        assert_eq!((shown.selected(), shown.curve()), (None, curve()));
        assert_eq!(shown.events(), []);

        // "Add point" belongs to no point, with one selected or without.
        let add = shown
            .graph
            .read_with(shown.cx, |graph, _| graph.add_focus.clone());
        for (escapes, slot) in [(1, None), (2, Some(LOW))] {
            shown.set(|graph, cx| graph.set_selected(slot, cx));
            shown.cx.update(|window, cx| window.focus(&add, cx));
            shown.draw();
            shown.press_key("escape");
            assert_eq!(shown.escapes(), escapes);
            assert!(shown.add_focused());
        }

        // On a point Escape goes to the surroundings as before.
        shown.focus(LOW);
        shown.draw();
        shown.press_key("escape");
        assert_eq!(shown.escapes(), 3);
        assert_eq!(shown.focused(), Some(LOW));

        // The mouse holds the point.
        let at = handle(&curve(), LOW);
        shown.down(at, MouseButton::Left);
        shown.press_key("enter");
        assert_eq!(shown.focused(), Some(LOW));
        shown.up(at, MouseButton::Left);
        shown.press_key("enter");
        assert!(shown.kind_focused());

        // The mouse holds the point while the focus is on a control.
        let kind = shown
            .graph
            .read_with(shown.cx, |graph, _| graph.kind_focus[0].clone());
        shown.down(at, MouseButton::Left);
        shown.cx.update(|window, cx| window.focus(&kind, cx));
        shown.draw();
        shown.press_key("escape");
        assert_eq!(shown.escapes(), 4);
        assert!(shown.kind_focused());
        shown.up(at, MouseButton::Left);

        // Something else is dragged, e.g. a strip: Escape is for that drag.
        let under = shown.cx.debug_bounds("under").expect("the mark").center();
        let under = (f32::from(under.x), f32::from(under.y));
        shown.down(under, MouseButton::Left);
        shown.drag((under.0 + 30.0, under.1));
        shown.cx.update(|window, cx| {
            assert!(cx.has_active_drag());
            window.focus(&kind, cx);
        });
        shown.draw();
        shown.press_key("escape");
        assert_eq!(shown.escapes(), 5);
        assert!(shown.kind_focused());
        shown.up(under, MouseButton::Left);
        shown.press_key("escape");
        assert_eq!(shown.focused(), Some(LOW));
    }

    #[gpui::test]
    fn enter_selects_its_point_again(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        for other in [Some(HIGH), None] {
            shown.start(curve());
            shown.focus(LOW);
            shown.set(|graph, cx| graph.set_selected(other, cx));
            shown.draw();
            shown.events();
            shown.press_key("enter");
            assert_eq!(shown.events(), [GraphEvent::Selected(Some(LOW))]);
            assert!(shown.kind_focused());
            shown.press_key("escape");
            assert_eq!(shown.focused(), Some(LOW));
        }
    }

    #[test]
    fn a_kinds_button_tells_its_point() {
        // By frequency the low one is the first.
        for (slot, number) in [(LOW, "1"), (HIGH, "2")] {
            for kind in KINDS {
                let name = kind_name(&curve(), slot, kind).expect("a point");
                assert!(name.contains(number) && name.contains(&kind_label(kind)));
                assert!(!name.contains('%'), "{name}");
            }
        }
        assert_eq!(kind_name(&curve(), 0, BandKind::Peak), None);
    }

    const WIDTH_ID: &str = "eq-width";

    impl Shown<'_> {
        /// The place on the width slider's track at `share` of it.
        fn width_at(&mut self, share: f32) -> (f32, f32) {
            let slider = self.cx.debug_bounds(WIDTH_ID).expect("shown");
            // The box has room for half a thumb, 8 pixels, at each end.
            let (left, width) = (slider.left() + px(8.0), slider.size.width - px(16.0));
            let at = point(left + width * share, slider.center().y);
            (f32::from(at.x), f32::from(at.y))
        }

        fn draw(&mut self) {
            self.cx.run_until_parked();
            self.cx.update(|window, cx| window.draw(cx).clear(cx));
        }

        fn width_focused(&mut self) -> bool {
            let focus = self
                .graph
                .read_with(self.cx, |graph, _| graph.width_focus.clone());
            self.cx.update(|window, _| focus.is_focused(window))
        }

        fn share(&mut self, slot: usize) -> f32 {
            graph::width_share(&self.curve().bands[slot].expect("a point"))
        }

        /// What the slider shows, 0 to 1.
        fn slider(&mut self) -> f32 {
            self.graph
                .read_with(self.cx, |graph, cx| graph.width.read(cx).value().end())
                / PERCENT
        }

        fn finger(&mut self, phase: TouchPhase, at: f32) {
            let (x, y) = self.width_at(at);
            self.cx.simulate_event(TouchEvent {
                id: TouchId(1),
                phase,
                position: point(px(x), px(y)),
                ..Default::default()
            });
        }

        fn width_state(&mut self) -> Entity<SliderState> {
            self.graph
                .read_with(self.cx, |graph, _| graph.width.clone())
        }
    }

    #[gpui::test]
    fn a_drag_of_the_width_reports_each_curve_and_the_release_the_last_one_once(
        cx: &mut TestAppContext,
    ) {
        for kind in KINDS {
            let mut shown = Shown::new(cx);
            shown.start(graph::set_kind(&curve(), LOW, kind));
            shown.select(Some(LOW));
            shown.draw();
            let before = shown.curve();
            let from = shown.width_at(0.8);
            shown.down(from, MouseButton::Left);
            assert!(shown.dragging());
            let mut last = shown.curve();
            assert_eq!(shown.events(), [GraphEvent::Dragged(last)], "{kind:?}");
            // The first move only starts the drag.
            shown.drag((from.0 - 5.0, from.1));
            // The middle and, beyond both ends of the track, the ends.
            for (at, share) in [(0.5, 0.5), (-0.3, 0.0), (1.3, 1.0), (0.25, 0.25)] {
                let to = shown.width_at(at);
                shown.drag(to);
                shown.draw();
                let now = shown.curve();
                assert!((shown.share(LOW) - share).abs() < 0.006, "{kind:?} {at}");
                assert!((shown.slider() - share).abs() < 0.006, "it follows");
                let events = shown.events();
                assert!(events.contains(&GraphEvent::Dragged(now)));
                assert!(events.iter().all(|e| matches!(e, GraphEvent::Dragged(_))));
                last = now;
            }
            // Nothing from outside or from the keys gets under the hand.
            shown.set(|graph, cx| graph.set_curve(other_curve(), cx));
            shown.cx.simulate_keystrokes("right");
            assert_eq!(shown.curve(), last);
            let to = shown.width_at(0.25);
            shown.up(to, MouseButton::Left);
            shown.draw();
            assert_eq!(shown.events(), [GraphEvent::DragEnded(last)], "{kind:?}");
            assert!(!shown.dragging());
            assert_eq!(shown.curve(), last);
            assert_eq!(last.bands[HIGH], before.bands[HIGH]);
            assert_eq!(shown.selected(), Some(LOW));
            assert!(shown.width_focused());
        }
    }

    #[gpui::test]
    fn a_press_on_the_width_without_a_change_reports_nothing(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        shown.select(Some(LOW));
        shown.start(graph::set_width(&curve(), LOW, 0.5));
        let at = shown.width_at(0.5);
        shown.down(at, MouseButton::Left);
        shown.set(|graph, cx| graph.set_curve(other_curve(), cx));
        shown.up(at, MouseButton::Left);
        shown.draw();
        assert_eq!(shown.events(), []);
        assert_eq!(shown.curve(), other_curve(), "shown at the release");
        assert!(shown.width_focused(), "a press on the thumb");
    }

    #[gpui::test]
    fn the_width_shows_the_selected_point_and_its_kinds_range(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let mut two = graph::set_width(&curve(), LOW, 0.2);
        two = graph::set_width(&two, HIGH, 0.9);
        shown.start(two);
        for (selected, share) in [(Some(LOW), 0.2), (Some(HIGH), 0.9), (None, 0.0)] {
            shown.select(selected);
            shown.draw();
            assert!((shown.slider() - share).abs() < 1e-3, "{selected:?}");
        }
        assert_eq!(shown.events(), [], "showing is no change");
        // Narrower than any shelf: the steepest one.
        shown.select(Some(LOW));
        shown.click("eq-kind-low-shelf");
        shown.draw();
        assert_eq!(shown.slider(), 0.0);
    }

    #[gpui::test]
    fn arrows_step_the_focused_width_and_stop_at_its_ends(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        shown.start(graph::set_width(&curve(), HIGH, 0.5));
        // The last point by frequency, two buttons, the kinds, the width.
        shown.focus(HIGH);
        for _ in 0..KINDS.len() + 3 {
            shown.tab(true);
        }
        assert!(shown.width_focused());
        for (key, wider, large) in [
            ("right", true, false),
            ("up", true, false),
            ("left", false, false),
            ("down", false, false),
            ("shift-right", true, true),
            ("shift-up", true, true),
            ("shift-left", false, true),
            ("shift-down", false, true),
        ] {
            let next = graph::step_width(&shown.curve(), HIGH, wider, large);
            shown.cx.simulate_keystrokes(key);
            assert_eq!(shown.curve(), next, "{key}");
            assert_eq!(shown.events(), [GraphEvent::DragEnded(next)], "{key}");
        }
        for (key, end) in [("shift-right", 1.0), ("shift-left", 0.0)] {
            for _ in 0..6 {
                shown.cx.simulate_keystrokes(key);
            }
            assert_eq!(shown.share(HIGH), end);
            shown.events();
            shown.cx.simulate_keystrokes(key);
            assert_eq!(shown.events(), [], "at the end");
        }
        assert!(shown.width_focused() && shown.selected() == Some(HIGH));
        let mixer = shown.page.read_with(shown.cx, |page, _| page.mixer_keys);
        assert_eq!(mixer, 0);
    }

    #[gpui::test]
    fn a_step_of_assistive_technology_on_the_slider_is_a_finished_change(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        shown.start(graph::set_width(&curve(), LOW, 0.5));
        shown.select(Some(LOW));
        shown.draw();
        for (by, wider) in [(1.0, true), (-1.0, false)] {
            let next = graph::step_width(&shown.curve(), LOW, wider, false);
            let slider = shown.width_state();
            slider.update_in(shown.cx, |slider, window, cx| {
                slider.step_thumb(false, by, window, cx)
            });
            shown.draw();
            assert_eq!(shown.events(), [GraphEvent::DragEnded(next)]);
            assert!(!shown.dragging());
            assert!((shown.slider() - shown.share(LOW)).abs() < 1e-3);
        }
    }

    #[gpui::test]
    fn a_finger_drags_the_width_until_its_lift_or_until_disabled(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        for disabled in [false, true] {
            shown.start(graph::set_width(&curve(), LOW, 0.5));
            shown.select(Some(LOW));
            shown.draw();
            shown.events();
            shown.finger(TouchPhase::Started, 0.5);
            assert!(shown.dragging(), "held from the first touch");
            assert_eq!(shown.events(), [], "at the width it has");
            for at in [0.7, 0.2] {
                shown.finger(TouchPhase::Moved, at);
                shown.draw();
                let now = shown.curve();
                assert!(shown.dragging() && shown.width_focused(), "{at}");
                assert!((shown.share(LOW) - at).abs() < 0.006, "{at}");
                assert_eq!(shown.events(), [GraphEvent::Dragged(now)], "{at}");
            }
            let last = shown.curve();
            if disabled {
                shown.set(|graph, cx| graph.set_disabled(true, cx));
                assert_eq!(shown.events(), [GraphEvent::DragEnded(last)]);
                // A change the slider sent before it was drawn disabled.
                let slider = shown.width_state();
                slider.update(shown.cx, |_, cx| cx.emit(SliderEvent::Change(90.0.into())));
                assert!(!shown.dragging());
                assert_eq!(shown.events(), []);
            }
            shown.finger(TouchPhase::Ended, 0.2);
            let end = (!disabled).then_some(GraphEvent::DragEnded(last));
            assert_eq!(shown.events(), Vec::from_iter(end));
            assert!(!shown.dragging());
            assert_eq!(shown.curve(), last);
        }
    }

    #[gpui::test]
    fn moves_after_a_width_drag_was_ended_early_change_nothing(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        for background in [false, true] {
            shown.start(graph::set_width(&curve(), LOW, 0.5));
            shown.select(Some(LOW));
            shown.draw();
            let at = shown.width_at(0.5);
            shown.down(at, MouseButton::Left);
            for at in [0.6, 0.7] {
                let at = shown.width_at(at);
                shown.drag(at);
            }
            let last = shown.curve();
            assert!((shown.share(LOW) - 0.7).abs() < 0.006);
            shown.events();
            if background {
                shown.cx.deactivate_window();
            } else {
                shown.set(|graph, cx| graph.release(cx));
            }
            assert_eq!(shown.events(), [GraphEvent::DragEnded(last)]);
            assert!(shown.cx.update(|_, cx| cx.has_active_drag()));
            for at in [0.9, 0.1] {
                let to = shown.width_at(at);
                shown.drag(to);
                shown.draw();
                assert_eq!(shown.events(), [], "{at}");
                assert_eq!(shown.curve(), last, "{at}");
                assert!((shown.slider() - shown.share(LOW)).abs() < 1e-3, "it stays");
            }
            let end = shown.width_at(0.1);
            shown.up(end, MouseButton::Left);
            assert_eq!(shown.events(), []);
            shown.activate();
        }
    }

    #[gpui::test]
    fn an_assistive_step_down_to_a_width_already_at_its_end_changes_nothing(
        cx: &mut TestAppContext,
    ) {
        let mut shown = Shown::new(cx);
        shown.start(graph::set_width(&curve(), LOW, 0.01));
        shown.select(Some(LOW));
        shown.draw();
        let narrowest = graph::set_width(&curve(), LOW, 0.0);
        let (graph, slider) = (shown.graph.clone(), shown.width_state());
        // In one frame: the slider still shows 1 % and steps to the 0 % the point has already.
        shown.cx.update(|window, cx| {
            graph.update(cx, |graph, cx| graph.set_curve(narrowest, cx));
            slider.update(cx, |slider, cx| slider.step_thumb(false, -1.0, window, cx));
        });
        shown.draw();
        assert_eq!(shown.events(), []);
        assert_eq!(shown.curve(), narrowest);
        assert_eq!(shown.slider(), 0.0);
    }

    #[gpui::test]
    fn without_a_selected_point_there_is_no_width_to_set(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let place = shown.cx.debug_bounds(WIDTH_ID);
        for (selected, disabled) in [(None, false), (Some(LOW), true)] {
            shown.select(selected);
            shown.set(|graph, cx| graph.set_disabled(disabled, cx));
            shown.draw();
            for share in [0.1, 0.9] {
                let at = shown.width_at(share);
                shown.down(at, MouseButton::Left);
                assert!(!shown.dragging());
                shown.up(at, MouseButton::Left);
            }
            assert_eq!((shown.curve(), shown.events()), (curve(), vec![]));
            assert!(!shown.width_focused());
        }
        assert_eq!(shown.cx.debug_bounds(WIDTH_ID), place, "in place");
    }

    /// The controls of the selected point, in Tab order after "Add point".
    const POINT_CONTROLS: [&str; 5] = [
        "eq-remove-point",
        KIND_IDS[0],
        KIND_IDS[1],
        KIND_IDS[2],
        WIDTH_ID,
    ];

    impl Shown<'_> {
        /// Selects the point at `LOW` and tabs from "Add point" to `control`.
        fn focus_control(&mut self, control: usize) -> FocusHandle {
            self.start(curve());
            self.select(Some(LOW));
            self.draw();
            let add = self
                .graph
                .read_with(self.cx, |graph, _| graph.add_focus.clone());
            self.cx.update(|window, cx| window.focus(&add, cx));
            for _ in 0..=control {
                self.cx.update(|window, cx| window.focus_next(cx));
            }
            self.draw();
            self.events();
            self.cx
                .update(|window, cx| window.focused(cx).expect("a focus"))
        }

        fn has_focus(&mut self, focus: &FocusHandle) -> bool {
            self.cx.update(|window, _| focus.is_focused(window))
        }
    }

    #[gpui::test]
    fn a_control_whose_point_the_owner_takes_away_leaves_the_focus_on_add_point(
        cx: &mut TestAppContext,
    ) {
        let mut shown = Shown::new(cx);
        for (control, id) in POINT_CONTROLS.into_iter().enumerate() {
            let focus = shown.focus_control(control);
            let mut changed = curve();
            changed.bands[LOW] = peak(300.0, 1.0);
            let changed = graph::set_kind(&changed, LOW, BandKind::LowShelf);
            for (what, kept) in [
                ("its point changed", changed),
                ("another point went", graph::remove(&changed, HIGH)),
            ] {
                shown.start(kept);
                shown.draw();
                assert!(shown.has_focus(&focus), "{id}: {what}");
            }

            // While the graph is off nothing takes the focus; it moves once the graph is on.
            shown.set(|graph, cx| graph.set_disabled(true, cx));
            shown.start(EqCurve::default());
            shown.draw();
            assert!(!shown.add_focused(), "{id}: disabled");
            shown.set(|graph, cx| graph.set_disabled(false, cx));
            shown.draw();
            assert!(shown.add_focused(), "{id}: enabled again");

            shown.focus_control(control);
            shown.set(|graph, cx| graph.set_curve(graph::remove(&curve(), LOW), cx));
            shown.draw();
            assert!(shown.add_focused(), "{id}: its point went");
            assert_eq!(
                shown.events(),
                vec![],
                "{id}: the owner's change is its own"
            );
        }
    }

    #[gpui::test]
    fn the_controls_of_a_point_follow_add_point_in_tab_order(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        for (control, id) in POINT_CONTROLS.into_iter().enumerate() {
            let focus = shown.focus_control(control);
            let expected = shown.graph.read_with(shown.cx, |graph, _| {
                let [peak, low, high] = graph.kind_focus.clone();
                let (remove, width) = (graph.remove_focus.clone(), graph.width_focus.clone());
                [remove, peak, low, high, width][control].clone()
            });
            assert_eq!(focus, expected, "{id}");
        }
    }

    #[test]
    fn the_width_tells_its_point() {
        for (slot, number) in [(LOW, "1"), (HIGH, "2")] {
            let name = width_name(&curve(), slot).expect("a point");
            assert!(name.contains(number) && !name.contains('%'), "{name}");
        }
        assert_eq!(width_name(&curve(), 0), None);
    }

    #[gpui::test]
    fn the_width_box_is_the_named_slider(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let curve = graph::set_width(&curve(), HIGH, 0.25);
        shown.start(curve);
        let node = |shown: &mut Shown, slot| {
            shown.select(slot);
            shown.draw();
            let graph = shown.graph.clone();
            shown.cx.update(|window, cx| {
                graph.update(cx, |graph, cx| {
                    let element = graph.width_slider(window, cx);
                    let mut node = accesskit::Node::new(element.a11y_role().expect("a role"));
                    element.write_a11y_info(&mut node);
                    node
                })
            })
        };
        for slot in [LOW, HIGH] {
            let share = f64::from(PERCENT * shown.share(slot));
            let slider = node(&mut shown, Some(slot));
            assert_eq!(slider.role(), Role::Slider);
            assert!(!slider.is_hidden());
            assert_eq!(slider.label(), width_name(&curve, slot).as_deref());
            let value = slider.numeric_value().expect("a value");
            assert!((value - share).abs() < 0.1, "{value} for {share}");
            assert_eq!(slider.min_numeric_value(), Some(0.0));
            assert_eq!(slider.max_numeric_value(), Some(100.0));
        }
        let none = node(&mut shown, None);
        let name = t!("audio.equalizer.width");
        assert_eq!(none.label(), Some(name.as_str()));
        assert_eq!(none.numeric_value(), Some(0.0));
    }

    #[gpui::test]
    fn clear_removes_one_or_all_points_once(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let clear = |shown: &mut Shown| {
            shown
                .graph
                .update_in(shown.cx, |graph, window, cx| graph.clear(window, cx));
            shown.cx.run_until_parked();
        };
        for count in [1, BANDS] {
            shown.start(filled(count));
            shown.focus(0);
            clear(&mut shown);
            let none = EqCurve::default();
            assert_eq!(
                shown.events(),
                [GraphEvent::Selected(None), GraphEvent::DragEnded(none)]
            );
            assert_eq!((shown.curve(), shown.selected()), (none, None));
            assert!(shown.add_focused());
            clear(&mut shown);
            assert_eq!(shown.events(), [], "empty already");
        }
        shown.start(curve());
        let at = handle(&curve(), LOW);
        shown.down(at, MouseButton::Left);
        clear(&mut shown);
        assert_eq!(shown.curve(), curve(), "under the hand");
        shown.up(at, MouseButton::Left);
        shown.set(|graph, cx| graph.set_disabled(true, cx));
        clear(&mut shown);
        assert_eq!(shown.curve(), curve(), "disabled");
    }

    const READOUT: &str = "eq-readout";
    const HINT: &str = "Add or select a point first.";

    impl Shown<'_> {
        /// Whether the line under the graph says `text` in the last frame.
        fn says(&mut self, text: &str) -> bool {
            let selector: &'static str = format!("{READOUT}: {text}").leak();
            self.cx.debug_bounds(selector).is_some()
        }

        /// The places of the line, the button under it and the mark under the graph.
        fn places(&mut self) -> [Bounds<Pixels>; 3] {
            [READOUT, "eq-add-point", "under"].map(|id| self.cx.debug_bounds(id).expect(id))
        }
    }

    #[gpui::test]
    fn the_line_says_the_selected_points_values(cx: &mut TestAppContext) {
        use BandKind::{HighShelf, LowShelf, Peak};
        let mut shown = Shown::new(cx);
        shown.select(Some(LOW));
        for (kind, hz, db, text) in [
            (Peak, 200.0, 3.0, "Point 1, Peak, 200 Hz, +3 dB"),
            (LowShelf, 20.0, -12.0, "Point 1, Low shelf, 20 Hz, −12 dB"),
            (Peak, 999.0, -0.5, "Point 1, Peak, 999 Hz, −0.5 dB"),
            (Peak, 1000.0, 0.0, "Point 1, Peak, 1 kHz, 0 dB"),
            (
                HighShelf,
                1200.0,
                4.5,
                "Point 1, High shelf, 1.2 kHz, +4.5 dB",
            ),
            (
                HighShelf,
                20_000.0,
                12.0,
                "Point 2, High shelf, 20 kHz, +12 dB",
            ),
        ] {
            let mut curve = curve();
            curve.bands[LOW] = peak(hz, db);
            shown.start(graph::set_kind(&curve, LOW, kind));
            assert!(shown.says(text), "{text}");
        }
    }

    #[gpui::test]
    fn the_line_follows_the_mouse_the_keys_the_kind_and_the_selection(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let first = "Point 1, Peak, 200 Hz, +3 dB";
        let start = handle(&curve(), LOW);
        shown.down(start, MouseButton::Left);
        assert!(shown.says(first), "selected by the press");
        let mut last = first.to_owned();
        for (hz, db, text) in [
            (500.0, 6.0, "Hz, +6 dB"),
            (2000.0, -4.5, "kHz, −4.5 dB"),
            (8000.0, 0.0, "kHz, 0 dB"),
        ] {
            shown.drag((plot().x(hz), plot().y(db)));
            assert!(shown.dragging());
            let now = point_name(&shown.curve(), LOW).expect("a point");
            assert!(now.ends_with(text), "{now}");
            assert!(shown.says(&now) && !shown.says(&last), "{now}");
            last = now;
        }
        shown.up((plot().x(8000.0), plot().y(0.0)), MouseButton::Left);
        assert!(shown.says(&last), "after the release");

        shown.start(curve());
        shown.focus(LOW);
        shown.cx.simulate_keystrokes("up");
        assert!(shown.says("Point 1, Peak, 200 Hz, +3.5 dB"));
        shown.cx.simulate_keystrokes("right");
        assert!(shown.says("Point 1, Peak, 212 Hz, +3.5 dB"));
        shown.click(KIND_IDS[1]);
        assert!(shown.says("Point 1, Low shelf, 212 Hz, +3.5 dB"));

        let other = handle(&curve(), HIGH);
        shown.down(other, MouseButton::Left);
        shown.up(other, MouseButton::Left);
        assert!(shown.says("Point 2, Peak, 4 kHz, −6 dB"));
        assert!(!shown.says("Point 1, Low shelf, 212 Hz, +3.5 dB"));
    }

    #[gpui::test]
    fn without_a_selected_point_the_line_keeps_its_room_and_tells_how(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        assert!(shown.says(HINT));
        let places = shown.places();
        let [line, add, _] = places;
        assert_eq!(f32::from(line.top()), TOP + GRAPH_HEIGHT + 4.0);
        assert_eq!(f32::from(line.size.height), BALANCE_ROW_HEIGHT);
        assert!(line.bottom() < add.top());
        shown.select(Some(LOW));
        assert!(!shown.says(HINT));
        assert_eq!(shown.places(), places, "selected");
        shown.click("eq-remove-point");
        shown.select(None);
        assert!(shown.says(HINT));
        assert_eq!(shown.places(), places, "none selected");
        shown.start(EqCurve::default());
        shown.select(Some(LOW));
        assert!(shown.says(HINT), "an empty slot");
        assert_eq!(shown.places(), places, "no point at all");
    }

    #[gpui::test]
    fn the_line_is_plain_text_dimmed_with_the_graph(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        for (selected, size) in [(None, tokens::TEXT_SMALL), (Some(LOW), tokens::TEXT_BODY)] {
            shown.select(selected);
            for (disabled, opacity) in [(true, Some(0.5)), (false, None)] {
                shown.set(|graph, cx| graph.set_disabled(disabled, cx));
                let mut line = shown.graph.read_with(shown.cx, |graph, _| graph.readout());
                assert_eq!((Element::id(&line), line.a11y_role()), (None, None));
                let style = line.style();
                assert_eq!(style.opacity, opacity);
                assert_eq!(style.text.color, None, "the normal colour");
                assert_eq!(style.text.font_size, Some(px(size).into()));
            }
        }
    }

    /// The estimated width of `text` in `size`: a few percent more than in the system font.
    pub(in crate::ui) fn width(text: &str, size: f32) -> f32 {
        let em = |c: char| match c {
            '\u{3000}'.. => 1.0,
            _ if " .,'ijlftrI1".contains(c) => 0.33,
            _ if c.is_lowercase() => 0.58,
            _ => 0.66,
        };
        text.chars().map(em).sum::<f32>() * size
    }

    #[test]
    fn every_translation_of_the_line_fits_the_narrowest_popover() {
        use toolcrab_ui::i18n::{LANGUAGES, text_in};
        // The longest values may reach into the empty padding beside them, not past the panel.
        let room = toolcrab_platform::sizes::MACOS_PANEL_WIDTH
            - tokens::PANEL_PADDING
            - crate::ui::logic::ROW_PADDING;
        for language in LANGUAGES {
            let read = |key: &str, with: &[(&str, &dyn std::fmt::Display)]| {
                text_in(language.code, &format!("audio.equalizer.{key}"), with)
            };
            let hint = width(&read("select_point", &[]), tokens::TEXT_SMALL);
            assert!(hint <= room, "{}: hint {hint}", language.code);
            for kind in ["peak", "low_shelf", "high_shelf"] {
                let kind = read(&format!("kind.{kind}"), &[]);
                let text = read(
                    "point",
                    &[
                        ("number", &10),
                        ("kind", &kind),
                        ("hz", &"9.95 kHz"),
                        ("db", &"−11.5 dB"),
                    ],
                );
                let wide = width(&text, tokens::TEXT_BODY);
                assert!(wide <= room, "{}: {wide}: {text}", language.code);
            }
        }
    }
}
