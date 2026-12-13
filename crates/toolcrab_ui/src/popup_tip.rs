//! Tooltips of a popup whose window is only as large as what it shows (`panel::PopupWindow`):
//! GPUI draws a tooltip inside its element's window, which would cut it, so each shows in a
//! window of its own that the pointer passes through and that never takes the focus, right
//! against the popup on the side its caller prefers, or on the other where the display has no
//! room there (`frame`). It shows the
//! usual delay after the pointer came over its element (`TooltipDefaults`), at once while the
//! last one went less than the grace period ago, and goes when the pointer leaves the element
//! or the popup goes.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use gpui::{App, AppContext as _, SharedString};
use gpui_component::tooltip::{Tooltip, TooltipDefaults};
use toolcrab_platform::{CaretSide, Display, ScreenRect};

use crate::panel::PopupWindow;

/// An element's tooltip.
#[derive(Debug, Clone, PartialEq)]
pub struct Tip {
    /// Tells the element from the popup's others.
    pub id: SharedString,
    /// The text, as `tooltip::text` broke it.
    pub text: SharedString,
    /// The element's left edge from the popup's left edge, and its width, in points.
    pub span: (f64, f64),
}

/// The frame of a tooltip window of `size` for the element at `span` of the popup at `body`
/// (global points), inside `visible`: centred on the element, right against the popup, on the
/// `prefer` side where it fits, else on the other where it fits, else on the side with more
/// room, then pushed into `visible`.
pub fn frame(
    body: ScreenRect,
    span: (f64, f64),
    size: (f64, f64),
    visible: ScreenRect,
    prefer: CaretSide,
) -> ScreenRect {
    let band = ScreenRect {
        x: body.x + span.0 + span.1 / 2.0 - size.0 / 2.0,
        width: 0.0,
        ..body
    };
    let above_fits = body.y - visible.y >= size.1;
    let side = if prefer == CaretSide::Above && above_fits {
        CaretSide::Above
    } else {
        toolcrab_platform::caret_side(band, visible, size.1, 0.0)
    };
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
    /// (`None`); a tooltip up or waiting goes.
    pub fn set_body(&self, body: Option<(ScreenRect, CaretSide)>, cx: &mut App) {
        self.hide(cx);
        self.0.borrow_mut().body = body;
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
        let tips = self.clone();
        state.wait = Some(cx.spawn(async move |cx| {
            cx.background_executor().timer(defaults.show_delay()).await;
            cx.update(|cx| tips.show(&tip, cx));
        }));
    }

    /// The tooltip up or waiting goes.
    pub fn hide(&self, cx: &mut App) {
        let mut state = self.0.borrow_mut();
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
        let Some((body, prefer)) = state.body.filter(|_| state.over.as_ref() == Some(&tip.id))
        else {
            return;
        };
        let displays = (state.displays)();
        let Some(display) = toolcrab_platform::display_under(body, &displays) else {
            return;
        };
        let size = crate::tooltip::window_size(&tip.text, cx);
        let frame = frame(body, tip.span, size, display.visible, prefer);
        let view = cx.new(|_| Tooltip::new(tip.text.clone()));
        state.window.show(frame, view.into(), "tooltip", cx);
        state.shown = Some((tip.text.clone(), frame));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::{Context, IntoElement, ParentElement, Render, Styled, TestAppContext, Window, div};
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
        let below = frame(high, span, size, visible, CaretSide::Below);
        assert_eq!(
            below,
            rect(414.0, 66.0, 200.0, 60.0),
            "right below, centred"
        );
        let above = frame(low, span, size, visible, CaretSide::Below);
        assert_eq!(
            above,
            rect(414.0, 680.0, 200.0, 60.0),
            "no room below: right above"
        );
        let preferred_above = frame(middle, span, size, visible, CaretSide::Above);
        assert_eq!(
            preferred_above,
            rect(414.0, 340.0, 200.0, 60.0),
            "right above, as preferred"
        );
        let preferred_below = frame(middle, span, size, visible, CaretSide::Below);
        assert_eq!(
            preferred_below,
            rect(414.0, 436.0, 200.0, 60.0),
            "right below, as preferred"
        );
        let no_room_above = frame(high, span, size, visible, CaretSide::Above);
        assert_eq!(no_room_above, below, "no room above: right below");
        let edge = rect(1100.0, 400.0, 180.0, 36.0);
        let pushed = frame(edge, (150.0, 28.0), size, visible, CaretSide::Below);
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
}
