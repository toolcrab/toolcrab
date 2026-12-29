//! Tooltips of a popup whose window is only as large as what it shows ([`PopupWindow`]):
//! GPUI draws a tooltip inside its element's window, which would cut it, so each shows in a
//! window of its own that the pointer passes through, that never takes the focus and that is in
//! front of the popup, right against its element on the side its caller prefers, or on the
//! other where the display has no room there ([`frame`]). It shows the usual delay after the
//! pointer came over its element (`TooltipDefaults`), at once while the last one went less than
//! the grace period ago, and goes when the pointer leaves the element, a button is pressed on it
//! ([`PopupTips::tipped`]) or the popup goes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    AnyElement, App, AppContext as _, Bounds, Div, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, SharedString, Stateful, StatefulInteractiveElement as _,
    Styled as _, div,
};
use gpui_component::ElementExt as _;
use gpui_component::tooltip::{Tooltip, TooltipDefaults};
use toolcrab_platform::{CaretSide, Display, ScreenRect};

use crate::panel::PopupWindow;

/// An element's tooltip.
#[derive(Debug, Clone, PartialEq)]
pub struct Tip {
    /// Tells the element from the popup's others.
    pub id: SharedString,
    /// The text, as [`crate::tooltip::text`] broke it.
    pub text: SharedString,
    /// The element's left edge from the popup's left edge, and its width, in points.
    pub span: (f64, f64),
    /// The element's top edge from the popup's top edge, and its height, in points; `None`: the
    /// popup's whole height.
    pub extent: Option<(f64, f64)>,
}

/// The frame of a tooltip window of `size` for the element at `span` and `extent` (as [`Tip`]'s)
/// of the popup at `body` (global points), inside `visible`: centred on the element, right
/// against its top or bottom edge, on the `prefer` side where it fits, else on the other where
/// it fits, else on the side with more room, then pushed into `visible`.
pub fn frame(
    body: ScreenRect,
    span: (f64, f64),
    extent: Option<(f64, f64)>,
    size: (f64, f64),
    visible: ScreenRect,
    prefer: CaretSide,
) -> ScreenRect {
    let (top, height) = extent.unwrap_or((0.0, body.height));
    let band = ScreenRect {
        x: body.x + span.0 + span.1 / 2.0 - size.0 / 2.0,
        y: body.y + top,
        width: 0.0,
        height,
    };
    let side = toolcrab_platform::preferred_side(band, visible, size.1, 0.0, prefer);
    toolcrab_platform::near_caret(band, visible, size, 0.0, side)
}

/// The tooltips of one popup. Cloning gives another handle to the same.
#[derive(Clone)]
pub struct PopupTips(Rc<RefCell<State>>);

struct State {
    window: PopupWindow,
    /// The popup's frame while it is up, and the side its tooltips prefer.
    body: Option<(ScreenRect, CaretSide)>,
    /// The element the pointer is over.
    over: Option<SharedString>,
    /// Shows `over`'s tooltip once the delay is over; dropping it drops the show.
    wait: Option<gpui::Task<()>>,
    /// The tooltip shown: its text and its window's frame.
    shown: Option<(SharedString, ScreenRect)>,
    /// When the last tooltip shown went.
    gone_at: Option<Instant>,
    displays: fn() -> Vec<Display>,
}

impl Default for PopupTips {
    fn default() -> Self {
        Self::with_displays(toolcrab_platform::displays)
    }
}

impl PopupTips {
    /// Tooltips placed on the displays `displays` gives.
    pub fn with_displays(displays: fn() -> Vec<Display>) -> Self {
        Self(Rc::new(RefCell::new(State {
            window: PopupWindow::passing_pointer(),
            body: None,
            over: None,
            wait: None,
            shown: None,
            gone_at: None,
            displays,
        })))
    }

    /// The popup is up at a frame (global points) with its tooltips preferring a side, or gone
    /// (`None`). A tooltip up or waiting stays when the body is the same as before, else goes,
    /// so an owner may tell it at every placement.
    pub fn set_body(&self, body: Option<(ScreenRect, CaretSide)>, cx: &mut App) {
        let state = self.0.borrow();
        if state.body == body {
            return;
        }
        if state.wait.is_some() || state.shown.is_some() {
            log::debug!(
                "popup tip: {:?} goes, the body changed from {:?} to {body:?}",
                state.over,
                state.body
            );
        }
        drop(state);
        self.hide(cx);
        self.0.borrow_mut().body = body;
    }

    /// `child` in a holder `id`, drawn as `id` (`debug_selector`), with the tooltip `text` as
    /// written ([`crate::tooltip::text`] breaks it), placed against the holder's bounds as last
    /// drawn, the popup's frame being its window's: the pointer coming over the holder or leaving
    /// it tells [`PopupTips::hover`], and any button pressed on it makes the tooltip go. Works for
    /// a child that takes no hover itself, such as a disabled `Button`. The holder is a `div` the
    /// size of `child` unless its parent stretches it (a column stretches its children across),
    /// which the tooltip then centres on. Without a text the holder stays, so what it holds keeps
    /// its state.
    pub fn tipped(
        &self,
        id: impl Into<SharedString>,
        text: Option<SharedString>,
        child: impl IntoElement,
    ) -> Stateful<Div> {
        let id = id.into();
        let selector = id.to_string();
        let holder = div().id(id.clone()).flex_none().child(child);
        let Some(text) = text else {
            return holder.debug_selector(move || selector);
        };
        let text = crate::tooltip::text(text);
        let drawn: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::default();
        let measured = drawn.clone();
        let (hovered, pressed) = (self.clone(), self.clone());
        holder
            .debug_selector(move || selector)
            .on_prepaint(move |bounds, _, _| measured.set(Some(bounds)))
            .on_hover(move |over, _, cx| {
                let Some(bounds) = drawn.get() else {
                    log::debug!("popup tip: {id} hovered before it was drawn");
                    return;
                };
                let points = |pixels: Pixels| f64::from(f32::from(pixels));
                let tip = Tip {
                    id: id.clone(),
                    text: text.clone(),
                    span: (points(bounds.origin.x), points(bounds.size.width)),
                    extent: Some((points(bounds.origin.y), points(bounds.size.height))),
                };
                hovered.hover(tip, *over, cx);
            })
            .capture_any_mouse_down(move |_, _, cx| pressed.hide(cx))
    }

    /// [`PopupTips::tipped`] for a line cut to its room: the holder shrinks with `child`.
    pub fn tipped_line(
        &self,
        id: impl Into<SharedString>,
        text: Option<SharedString>,
        child: impl IntoElement,
    ) -> AnyElement {
        self.tipped(id, text, child)
            .flex_initial()
            .min_w_0()
            .into_any_element()
    }

    /// The pointer came over (`over`) the element of `tip`, or left it.
    pub fn hover(&self, tip: Tip, over: bool, cx: &mut App) {
        if !over {
            if self.0.borrow().over.as_ref() == Some(&tip.id) {
                self.hide(cx);
            }
            return;
        }
        self.hide(cx);
        let defaults = TooltipDefaults::global(cx);
        let now = cx.background_executor().now();
        let mut state = self.0.borrow_mut();
        state.over = Some(tip.id.clone());
        let at_once = state
            .gone_at
            .is_some_and(|gone| now.saturating_duration_since(gone) < defaults.grace_period());
        if at_once {
            drop(state);
            self.show(&tip, cx);
            return;
        }
        log::debug!("popup tip: {} waits", tip.id);
        let tips = self.clone();
        state.wait = Some(cx.spawn(async move |cx| {
            cx.background_executor().timer(defaults.show_delay()).await;
            cx.update(|cx| tips.show(&tip, cx));
        }));
    }

    /// The tooltip up or waiting goes.
    pub fn hide(&self, cx: &mut App) {
        let mut state = self.0.borrow_mut();
        if state.wait.is_some() || state.shown.is_some() {
            log::debug!("popup tip: {:?} hidden", state.over);
        }
        state.over = None;
        state.wait = None;
        if state.shown.take().is_some() {
            state.gone_at = Some(cx.background_executor().now());
            state.window.close(cx);
        }
    }

    /// The tooltip shown now: its text and its window's frame (global points); also where its
    /// window could not be opened.
    pub fn shown(&self) -> Option<(SharedString, ScreenRect)> {
        self.0.borrow().shown.clone()
    }

    /// Shows `tip` while the pointer is still over its element and the popup is up on a
    /// display.
    fn show(&self, tip: &Tip, cx: &mut App) {
        let mut state = self.0.borrow_mut();
        let Some((body, prefer)) = state.body else {
            log::debug!("popup tip: {} not shown, no body", tip.id);
            return;
        };
        if state.over.as_ref() != Some(&tip.id) {
            log::debug!(
                "popup tip: {} not shown, the pointer is over {:?}",
                tip.id,
                state.over
            );
            return;
        }
        let displays = (state.displays)();
        let Some(display) = toolcrab_platform::display_under(body, &displays) else {
            log::debug!("popup tip: {} not shown, no display under {body:?}", tip.id);
            return;
        };
        let size = crate::tooltip::window_size(&tip.text, cx);
        let frame = frame(body, tip.span, tip.extent, size, display.visible, prefer);
        let view = cx.new(|_| Tooltip::new(tip.text.clone()));
        log::debug!("popup tip: {} shown at {frame:?}", tip.id);
        state.window.show(frame, view.into(), "tooltip", cx);
        state.shown = Some((tip.text.clone(), frame));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::{Context, Render, TestAppContext, Window, px};
    use toolcrab_platform::DisplayId;

    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width,
            height,
        }
    }

    /// One display with a 25-point menu bar.
    fn desk() -> Vec<Display> {
        vec![Display {
            id: DisplayId(1),
            frame: rect(0.0, 0.0, 1280.0, 800.0),
            visible: rect(0.0, 25.0, 1280.0, 775.0),
            scale: 2.0,
        }]
    }

    fn overlaps(a: ScreenRect, b: ScreenRect) -> bool {
        a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
    }

    fn inside(inner: ScreenRect, outer: ScreenRect) -> bool {
        inner.x >= outer.x
            && inner.y >= outer.y
            && inner.x + inner.width <= outer.x + outer.width
            && inner.y + inner.height <= outer.y + outer.height
    }

    #[test]
    fn the_frame_is_on_the_preferred_side_where_it_fits_else_the_other_and_centred_on_the_element()
    {
        let visible = desk()[0].visible;
        let size = (200.0, 60.0);
        let span = (100.0, 28.0);
        let high = rect(400.0, 30.0, 180.0, 36.0);
        let low = rect(400.0, 740.0, 180.0, 36.0);
        let middle = rect(400.0, 400.0, 180.0, 36.0);
        let below = frame(high, span, None, size, visible, CaretSide::Below);
        assert_eq!(
            below,
            rect(414.0, 66.0, 200.0, 60.0),
            "right below, centred"
        );
        let above = frame(low, span, None, size, visible, CaretSide::Below);
        assert_eq!(
            above,
            rect(414.0, 680.0, 200.0, 60.0),
            "no room below: right above"
        );
        let preferred_above = frame(middle, span, None, size, visible, CaretSide::Above);
        assert_eq!(
            preferred_above,
            rect(414.0, 340.0, 200.0, 60.0),
            "right above, as preferred"
        );
        let preferred_below = frame(middle, span, None, size, visible, CaretSide::Below);
        assert_eq!(
            preferred_below,
            rect(414.0, 436.0, 200.0, 60.0),
            "right below, as preferred"
        );
        let no_room_above = frame(high, span, None, size, visible, CaretSide::Above);
        assert_eq!(no_room_above, below, "no room above: right below");
        let edge = rect(1100.0, 400.0, 180.0, 36.0);
        let pushed = frame(edge, (150.0, 28.0), None, size, visible, CaretSide::Below);
        assert_eq!(pushed.x + pushed.width, 1280.0, "pushed in from the right");
        for (body, tip) in [
            (high, below),
            (low, above),
            (middle, preferred_above),
            (middle, preferred_below),
            (edge, pushed),
        ] {
            assert!(inside(tip, visible) && !overlaps(tip, body), "{tip:?}");
        }
    }

    /// The tooltip of `text` as gpui-component draws it, in a wrapper drawn as `tip`.
    struct Drawn(gpui::Entity<Tooltip>);

    impl Render for Drawn {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            use gpui::InteractiveElement as _;
            gpui_component::h_flex().items_start().size_full().child(
                div()
                    .flex_none()
                    .debug_selector(|| "tip".into())
                    .child(self.0.clone()),
            )
        }
    }

    #[gpui::test]
    fn the_window_size_holds_the_drawn_tooltip_with_a_point_or_two_to_spare(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_component::init);
        for text in [
            "Close",
            "Copier la sélection",
            "Lire à voix haute à chaque sélection, longtemps, encore et encore, puis encore",
            "選択するたびに読み上げ",
        ] {
            let text = crate::tooltip::text(text);
            let size = cx.update(|cx| crate::tooltip::window_size(&text, cx));
            let (_, window) =
                cx.add_window_view(|_, cx| Drawn(cx.new(|_| Tooltip::new(text.clone()))));
            window.run_until_parked();
            let drawn = window.debug_bounds("tip").expect("drawn").size;
            let drawn = (
                f64::from(f32::from(drawn.width)),
                f64::from(f32::from(drawn.height)),
            );
            assert!(
                (0.0..=3.0).contains(&(size.0 - drawn.0)),
                "{text}: {size:?} {drawn:?}"
            );
            assert!(
                (0.0..=1.0).contains(&(size.1 - drawn.1)),
                "{text}: {size:?} {drawn:?}"
            );
        }
    }

    fn tip(id: &str, left: f64) -> Tip {
        Tip {
            id: id.to_owned().into(),
            text: format!("{id} it").into(),
            span: (left, 28.0),
            extent: None,
        }
    }

    #[gpui::test]
    fn a_tooltip_shows_after_the_delay_and_goes_when_the_pointer_leaves_or_the_popup_goes(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_component::init);
        let tips = PopupTips::with_displays(desk);
        let body = rect(400.0, 740.0, 180.0, 36.0);
        let shown = |tips: &PopupTips| tips.shown().map(|(text, _)| text.to_string());
        let wait = |cx: &mut TestAppContext, ms: u64| {
            cx.executor().advance_clock(Duration::from_millis(ms));
            cx.run_until_parked();
        };
        cx.update(|cx| tips.hover(tip("copy", 4.0), true, cx));
        wait(cx, 400);
        assert_eq!(shown(&tips), None, "no popup up");
        cx.update(|cx| {
            tips.set_body(Some((body, CaretSide::Below)), cx);
            tips.hover(tip("copy", 4.0), true, cx);
        });
        wait(cx, 499);
        assert_eq!(shown(&tips), None, "the delay is not over");
        wait(cx, 1);
        assert_eq!(shown(&tips).as_deref(), Some("copy it"));
        let (_, frame) = tips.shown().unwrap();
        assert!(
            frame.y + frame.height <= body.y,
            "above a popup low on the display"
        );
        cx.update(|cx| tips.hover(tip("close", 100.0), false, cx));
        assert!(
            tips.shown().is_some(),
            "leaving another element changes nothing"
        );
        cx.update(|cx| tips.hover(tip("copy", 4.0), false, cx));
        assert_eq!(shown(&tips), None, "gone with the pointer");
        wait(cx, 299);
        cx.update(|cx| tips.hover(tip("close", 100.0), true, cx));
        assert_eq!(
            shown(&tips).as_deref(),
            Some("close it"),
            "at once within the grace period"
        );
        cx.update(|cx| tips.set_body(None, cx));
        assert_eq!(shown(&tips), None, "gone with the popup");
        wait(cx, 300);
        cx.update(|cx| {
            tips.set_body(Some((body, CaretSide::Below)), cx);
            tips.hover(tip("copy", 4.0), true, cx);
            tips.hover(tip("copy", 4.0), false, cx);
        });
        wait(cx, 1000);
        assert_eq!(shown(&tips), None, "left before the delay was over");
    }

    #[test]
    fn with_its_extent_the_frame_is_right_against_the_element_not_the_whole_popup() {
        let visible = desk()[0].visible;
        let size = (120.0, 30.0);
        let span = (20.0, 40.0);
        let tall = rect(400.0, 470.0, 300.0, 330.0);
        let (top, bottom) = (Some((10.0, 28.0)), Some((290.0, 28.0)));
        let above = frame(tall, span, top, size, visible, CaretSide::Above);
        assert_eq!(
            above,
            rect(380.0, 450.0, 120.0, 30.0),
            "right above the element, centred on it"
        );
        let below = frame(tall, span, top, size, visible, CaretSide::Below);
        assert_eq!(
            below,
            rect(380.0, 508.0, 120.0, 30.0),
            "right below the element"
        );
        let low = frame(tall, span, bottom, size, visible, CaretSide::Below);
        assert_eq!(
            low,
            rect(380.0, 730.0, 120.0, 30.0),
            "no room below a bottom-row element at the bottom of the screen: right above it"
        );
        let whole = frame(tall, span, None, size, visible, CaretSide::Below);
        assert_eq!(
            whole,
            rect(380.0, 440.0, 120.0, 30.0),
            "without an extent: above the whole popup"
        );
        let high = rect(400.0, 30.0, 300.0, 300.0);
        let no_room_above = frame(
            high,
            span,
            Some((5.0, 28.0)),
            size,
            visible,
            CaretSide::Above,
        );
        assert_eq!(
            no_room_above,
            rect(380.0, 63.0, 120.0, 30.0),
            "no room above: right below the element"
        );
        let edge = rect(1200.0, 400.0, 80.0, 200.0);
        let pushed = frame(edge, (60.0, 20.0), top, size, visible, CaretSide::Below);
        assert_eq!(pushed.x + pushed.width, 1280.0, "pushed in from the right");
        for tip in [above, below, low, whole, no_room_above, pushed] {
            assert!(inside(tip, visible), "{tip:?}");
        }
    }

    #[gpui::test]
    fn the_same_body_keeps_the_tooltip_and_a_changed_one_or_none_makes_it_go(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_component::init);
        let tips = PopupTips::with_displays(desk);
        let body = rect(400.0, 300.0, 180.0, 36.0);
        let wait = |cx: &mut TestAppContext, ms: u64| {
            cx.executor().advance_clock(Duration::from_millis(ms));
            cx.run_until_parked();
        };
        let up = |cx: &mut TestAppContext, body: ScreenRect| {
            cx.update(|cx| {
                tips.set_body(Some((body, CaretSide::Below)), cx);
                tips.hover(tip("copy", 4.0), true, cx);
            });
        };
        up(cx, body);
        cx.update(|cx| tips.set_body(Some((body, CaretSide::Below)), cx));
        wait(cx, 500);
        assert!(tips.shown().is_some(), "the same body: the wait goes on");
        cx.update(|cx| tips.set_body(Some((body, CaretSide::Below)), cx));
        assert!(tips.shown().is_some(), "the same body: the tooltip stays");
        cx.update(|cx| tips.set_body(Some((body, CaretSide::Above)), cx));
        assert!(tips.shown().is_none(), "another side: gone");
        wait(cx, 1000);
        up(cx, body);
        wait(cx, 500);
        let moved = rect(410.0, 300.0, 180.0, 36.0);
        assert!(tips.shown().is_some(), "up again");
        cx.update(|cx| tips.set_body(Some((moved, CaretSide::Below)), cx));
        assert!(tips.shown().is_none(), "another frame: gone");
        wait(cx, 1000);
        up(cx, body);
        wait(cx, 500);
        assert!(tips.shown().is_some(), "up again");
        cx.update(|cx| tips.set_body(None, cx));
        assert!(tips.shown().is_none(), "no body: gone");
    }

    /// A body of two rows: a small element at the top, a label and a disabled button at the
    /// bottom, each with its tooltip.
    struct Rows(PopupTips);

    impl Render for Rows {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            use gpui::InteractiveElement as _;
            use gpui_component::Disableable as _;
            use gpui_component::button::Button;
            let tips = &self.0;
            gpui_component::v_flex()
                .w(px(300.0))
                .h(px(300.0))
                .justify_between()
                .items_start()
                .child(
                    tips.tipped("top", Some("top it".into()), div().w(px(40.0)).h(px(20.0)))
                        .debug_selector(|| "top".into()),
                )
                .child(
                    gpui_component::h_flex()
                        .gap(px(12.0))
                        .p(px(8.0))
                        .child(
                            tips.tipped(
                                "label",
                                Some("label it".into()),
                                div().w(px(120.0)).h(px(24.0)),
                            )
                            .debug_selector(|| "label".into()),
                        )
                        .child(
                            tips.tipped(
                                "off",
                                Some("off it".into()),
                                Button::new("off-button").label("Off").disabled(true),
                            )
                            .debug_selector(|| "off".into()),
                        ),
                )
        }
    }

    #[gpui::test]
    fn a_held_element_gets_its_tooltip_against_its_drawn_bounds_and_loses_it_on_a_press_or_leaving(
        cx: &mut TestAppContext,
    ) {
        use gpui::{Modifiers, MouseButton, VisualTestContext};
        cx.update(gpui_component::init);
        let tips = PopupTips::with_displays(desk);
        let body = rect(400.0, 495.0, 300.0, 300.0);
        cx.update(|cx| tips.set_body(Some((body, CaretSide::Below)), cx));
        let held = tips.clone();
        let (_, window) = cx.add_window_view(|_, _| Rows(held));
        window.run_until_parked();
        let shown = |tips: &PopupTips| tips.shown().map(|(text, _)| text.to_string());
        let drawn = |window: &mut VisualTestContext, selector: &'static str| {
            let bounds = window.debug_bounds(selector).expect("drawn");
            let points = |pixels: Pixels| f64::from(f32::from(pixels));
            let at = rect(
                body.x + points(bounds.origin.x),
                body.y + points(bounds.origin.y),
                points(bounds.size.width),
                points(bounds.size.height),
            );
            (bounds.center(), at)
        };
        let wait = |window: &mut VisualTestContext, ms: u64| {
            window.executor().advance_clock(Duration::from_millis(ms));
            window.run_until_parked();
        };
        let centred = |tip: ScreenRect, on: ScreenRect| {
            ((tip.x + tip.width / 2.0) - (on.x + on.width / 2.0)).abs() < 0.01
        };

        let (label_at, label) = drawn(window, "label");
        window.simulate_mouse_move(label_at, None, Modifiers::none());
        wait(window, 499);
        assert_eq!(shown(&tips), None, "the delay is not over");
        wait(window, 1);
        assert_eq!(shown(&tips).as_deref(), Some("label it"));
        let (_, tip) = tips.shown().unwrap();
        assert!(
            centred(tip, label),
            "centred on the label: {tip:?} {label:?}"
        );
        assert!(
            (tip.y + tip.height - label.y).abs() < 0.01,
            "no room below: right above the label, not above the body: {tip:?} {label:?}"
        );
        assert!(tip.y + tip.height > body.y);

        window.simulate_mouse_down(label_at, MouseButton::Left, Modifiers::none());
        window.run_until_parked();
        assert_eq!(shown(&tips), None, "gone on a press");
        wait(window, 1000);
        assert_eq!(shown(&tips), None, "gone while the pointer stays");
        window.simulate_mouse_up(label_at, MouseButton::Left, Modifiers::none());
        window.run_until_parked();

        let (off_at, off) = drawn(window, "off");
        window.simulate_mouse_move(off_at, None, Modifiers::none());
        wait(window, 500);
        assert_eq!(
            shown(&tips).as_deref(),
            Some("off it"),
            "a disabled button gets its tooltip"
        );
        let (_, tip) = tips.shown().unwrap();
        assert!(centred(tip, off), "centred on the button: {tip:?} {off:?}");
        assert!((tip.y + tip.height - off.y).abs() < 0.01, "{tip:?} {off:?}");

        window.simulate_mouse_move(gpui::point(px(250.0), px(150.0)), None, Modifiers::none());
        window.run_until_parked();
        assert_eq!(shown(&tips), None, "gone with the pointer");

        wait(window, 1000);
        let (top_at, top) = drawn(window, "top");
        window.simulate_mouse_move(top_at, None, Modifiers::none());
        wait(window, 500);
        assert_eq!(shown(&tips).as_deref(), Some("top it"));
        let (_, tip) = tips.shown().unwrap();
        assert!(centred(tip, top), "{tip:?} {top:?}");
        assert!(
            (tip.y - (top.y + top.height)).abs() < 0.01,
            "right below the top-row element, as preferred: {tip:?} {top:?}"
        );
    }

    /// One element held without a tooltip.
    struct Plain(PopupTips);

    impl Render for Plain {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            gpui_component::h_flex()
                .items_start()
                .size_full()
                .child(self.0.tipped("plain", None, div().w(px(40.0)).h(px(20.0))))
        }
    }

    #[gpui::test]
    fn a_holder_without_a_text_is_drawn_as_its_id_and_shows_no_tooltip(cx: &mut TestAppContext) {
        use gpui::Modifiers;
        cx.update(gpui_component::init);
        let tips = PopupTips::with_displays(desk);
        let body = rect(400.0, 300.0, 300.0, 300.0);
        cx.update(|cx| tips.set_body(Some((body, CaretSide::Below)), cx));
        let held = tips.clone();
        let (_, window) = cx.add_window_view(|_, _| Plain(held));
        window.run_until_parked();
        let bounds = window.debug_bounds("plain").expect("drawn as its id");
        assert_eq!(
            bounds.size,
            gpui::size(px(40.0), px(20.0)),
            "the size of what it holds"
        );
        window.simulate_mouse_move(bounds.center(), None, Modifiers::none());
        window.executor().advance_clock(Duration::from_millis(1000));
        window.run_until_parked();
        assert_eq!(tips.shown(), None);
    }
}
