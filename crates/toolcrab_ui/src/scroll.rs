//! A vertical scroll area that sits inside another one and hands the wheel on at its ends.
//!
//! Every inner vertical scroll area of the app goes through [`ChainScroll::overflow_y_chained`],
//! so the wheel over it moves it while it can move, and the area around it after that.
//! [`hand_off_wheel`] does the same for any other area that implements [`WheelArea`].

use gpui::{
    AnyElement, App, Bounds, DispatchPhase, Div, Element, ElementId, GlobalElementId, Hitbox,
    HitboxBehavior, HitboxId, InspectorElementId, InteractiveElement, IntoElement, LayoutId,
    ListState, ParentElement, Pixels, ScrollEvent, ScrollHandle, Stateful,
    StatefulInteractiveElement, StyleRefinement, Styled, Window, div, point, px,
};
use gpui_component::scroll::ScrollableElement;
use std::mem;

/// Left over at an end, less than this is too little to see: the wheel goes on.
const EDGE: f32 = 0.5;

/// Whether an area scrolled to `offset` (0 at the top, down to `-max_offset` at the bottom, as
/// gpui counts it) moves for a wheel `delta` (positive scrolls up, as gpui gives it, natural
/// scrolling already applied by the system). No: the area around it should take the wheel.
pub fn takes_wheel(offset: f32, max_offset: f32, delta: f32) -> bool {
    if !delta.is_finite() || delta == 0.0 || max_offset.is_nan() || max_offset <= EDGE {
        return false;
    }
    let scrolled = (-offset).clamp(0.0, max_offset);
    if delta > 0.0 {
        scrolled > EDGE
    } else {
        max_offset - scrolled > EDGE
    }
}

/// A vertical scroll area as the wheel hand-off sees it. Offsets count as gpui counts them: 0 at
/// the top, down to `-max_scroll_y()` at the bottom.
pub trait WheelArea: 'static {
    /// How far the area is scrolled now.
    fn scroll_y(&self) -> Pixels;
    /// How far the area can scroll; 0 when its content fits.
    fn max_scroll_y(&self) -> Pixels;
    /// Scrolls the area to `y`, already within `-max_scroll_y()..=0`.
    fn set_scroll_y(&self, y: Pixels);
}

impl WheelArea for ScrollHandle {
    fn scroll_y(&self) -> Pixels {
        self.offset().y
    }

    fn max_scroll_y(&self) -> Pixels {
        self.max_offset().y
    }

    fn set_scroll_y(&self, y: Pixels) {
        let mut offset = self.offset();
        offset.y = y;
        self.set_offset(offset);
    }
}

impl WheelArea for ListState {
    fn scroll_y(&self) -> Pixels {
        self.scroll_px_offset_for_scrollbar().y
    }

    fn max_scroll_y(&self) -> Pixels {
        self.max_offset_for_scrollbar().y
    }

    fn set_scroll_y(&self, y: Pixels) {
        self.set_offset_from_scrollbar(point(px(0.), y));
    }
}

/// Lets `area` take a vertical wheel over `hitbox` while it can move that way, and passes the
/// wheel on to the areas around it at its ends. Call it in `paint`, after painting the children:
/// it listens in the capture phase, so areas inside act first, and an outer gpui-component area
/// (which scrolls in the capture phase) acts only on what is passed on.
pub fn hand_off_wheel(area: impl WheelArea, hitbox: HitboxId, window: &mut Window) {
    let view = window.current_view();
    window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
        if phase != DispatchPhase::Capture || !hitbox.should_handle_scroll(window) {
            return;
        }
        let delta = event.delta.pixel_delta(window.line_height());
        if delta.x.abs() > delta.y.abs() {
            return;
        }
        let offset = area.scroll_y();
        let max = area.max_scroll_y();
        if !takes_wheel(offset.as_f32(), max.as_f32(), delta.y.as_f32()) {
            return;
        }
        area.set_scroll_y((offset + delta.y).clamp(-max, px(0.)));
        cx.notify(view);
        cx.stop_propagation();
    });
}

/// Moves the area's size and its place among its siblings out of `style`, for the frame around it.
fn take_box(style: &mut StyleRefinement) -> StyleRefinement {
    StyleRefinement {
        size: mem::take(&mut style.size),
        min_size: mem::take(&mut style.min_size),
        max_size: mem::take(&mut style.max_size),
        margin: mem::take(&mut style.margin),
        flex_grow: style.flex_grow.take(),
        flex_shrink: style.flex_shrink.take(),
        flex_basis: style.flex_basis.take(),
        align_self: style.align_self.take(),
        ..Default::default()
    }
}

/// `overflow_y_chained` for the stateful div a vertical scroll area is made of.
pub trait ChainScroll {
    /// As `overflow_y_scroll`, but at its top or bottom the wheel scrolls the area around it.
    /// Keep text inputs out of it: one that scrolls takes the wheel before this area sees it.
    fn overflow_y_chained(self) -> ChainedScroll;
}

impl ChainScroll for Stateful<Div> {
    fn overflow_y_chained(mut self) -> ChainedScroll {
        ChainedScroll {
            id: self.interactivity().element_id.clone(),
            content: Some(self),
            handle: None,
            scrollbar: false,
        }
    }
}

/// A vertical scroll area that lets the wheel go on at its ends; see [`ChainScroll`].
pub struct ChainedScroll {
    id: Option<ElementId>,
    content: Option<Stateful<Div>>,
    handle: Option<ScrollHandle>,
    scrollbar: bool,
}

impl ChainedScroll {
    /// Scroll through `handle`, for a view that reads or sets the position itself.
    pub fn track_scroll(mut self, handle: &ScrollHandle) -> Self {
        self.handle = Some(handle.clone());
        self
    }

    /// Show a scrollbar, as gpui-component's `overflow_y_scrollbar` does: it stays put while the
    /// rows scroll under it.
    pub fn scrollbar(mut self) -> Self {
        self.scrollbar = true;
        self
    }

    fn content(&mut self) -> &mut Stateful<Div> {
        self.content
            .as_mut()
            .expect("the content is taken only when laid out")
    }
}

impl Styled for ChainedScroll {
    fn style(&mut self) -> &mut StyleRefinement {
        self.content().style()
    }
}

impl ParentElement for ChainedScroll {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.content().extend(elements);
    }
}

impl IntoElement for ChainedScroll {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

#[doc(hidden)]
pub struct Layout {
    child: AnyElement,
    handle: ScrollHandle,
}

impl Element for ChainedScroll {
    type RequestLayoutState = Layout;
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        self.id.clone()
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Layout) {
        let handle = match (self.handle.clone(), id) {
            (Some(handle), _) => handle,
            (None, Some(id)) => window.with_element_state(id, |handle: Option<ScrollHandle>, _| {
                let handle = handle.unwrap_or_default();
                (handle.clone(), handle)
            }),
            (None, None) => ScrollHandle::new(),
        };
        let mut content = self
            .content
            .take()
            .expect("an element is laid out once")
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .track_scroll(&handle);
        let mut child = if self.scrollbar {
            // Drawn inside the scrolling div, the bar would scroll with the rows and count as
            // content, so a short padded list would scroll by its padding.
            let mut frame = div();
            *frame.style() = take_box(content.style());
            frame
                .relative()
                .flex()
                .flex_col()
                .child(content.flex_grow_1().flex_shrink_1().min_h_0())
                .vertical_scrollbar(&handle)
                .into_any_element()
        } else {
            content.into_any_element()
        };
        (child.request_layout(window, cx), Layout { child, handle })
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Layout,
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        layout.child.prepaint(window, cx);
        hitbox
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        layout: &mut Layout,
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        layout.child.paint(window, cx);
        hand_off_wheel(layout.handle.clone(), hitbox.id, window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        Context, Entity, Modifiers, Render, ScrollDelta, TestAppContext, VisualTestContext, canvas,
        div, point, prelude::FluentBuilder as _,
    };
    use std::{cell::Cell, rc::Rc};

    #[test]
    fn at_the_top_only_a_downward_wheel_is_taken() {
        assert!(takes_wheel(0.0, 100.0, -10.0));
        assert!(!takes_wheel(0.0, 100.0, 10.0));
    }

    #[test]
    fn at_the_bottom_only_an_upward_wheel_is_taken() {
        assert!(takes_wheel(-100.0, 100.0, 10.0));
        assert!(!takes_wheel(-100.0, 100.0, -10.0));
    }

    #[test]
    fn in_the_middle_both_directions_are_taken() {
        assert!(takes_wheel(-50.0, 100.0, 10.0));
        assert!(takes_wheel(-50.0, 100.0, -10.0));
        // A delta larger than the room left still moves the area the rest of the way.
        assert!(takes_wheel(-50.0, 100.0, 500.0));
        assert!(takes_wheel(-50.0, 100.0, -500.0));
    }

    #[test]
    fn content_that_fits_never_takes_the_wheel() {
        for max in [0.0, EDGE, -3.0, f32::NAN] {
            assert!(!takes_wheel(0.0, max, -10.0), "{max}");
            assert!(!takes_wheel(0.0, max, 10.0), "{max}");
        }
    }

    #[test]
    fn a_remainder_too_small_to_see_counts_as_the_end() {
        assert!(!takes_wheel(-0.3, 100.0, 10.0));
        assert!(!takes_wheel(-99.7, 100.0, -10.0));
        assert!(takes_wheel(-0.6, 100.0, 10.0));
        assert!(takes_wheel(-99.4, 100.0, -10.0));
    }

    #[test]
    fn an_offset_past_an_end_counts_as_that_end() {
        assert!(!takes_wheel(4.0, 100.0, 10.0));
        assert!(takes_wheel(4.0, 100.0, -10.0));
        assert!(!takes_wheel(-130.0, 100.0, -10.0));
        assert!(takes_wheel(-130.0, 100.0, 10.0));
    }

    #[test]
    fn no_movement_is_never_taken() {
        for delta in [0.0, -0.0, f32::NAN, f32::INFINITY] {
            assert!(!takes_wheel(-50.0, 100.0, delta), "{delta}");
        }
    }

    /// A 100 px page of 430 px: 80 px, then a 50 px area of 150 px, then 300 px.
    struct Nested {
        inner: ScrollHandle,
        /// Where the top of the page is drawn.
        page_top: Rc<Cell<f32>>,
        /// The page as gpui-component draws it (scrolling in the capture phase), or a plain div.
        component: bool,
        /// Rows this tall in a padded inner area of at most 50 px with a scrollbar, in place of
        /// the plain one.
        list: Option<f32>,
    }

    impl Render for Nested {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let page_top = self.page_top.clone();
            let top = canvas(
                move |bounds, _, _| page_top.set(bounds.origin.y.as_f32()),
                |_, _, _, _| {},
            )
            .flex_none()
            .h(px(80.))
            .w_full();
            let inner = match self.list {
                None => div()
                    .id("inner")
                    .flex_none()
                    .h(px(50.))
                    .w_full()
                    .overflow_y_chained()
                    .track_scroll(&self.inner)
                    .child(div().flex_none().h(px(150.)).w_full()),
                Some(rows) => div()
                    .id("inner")
                    .flex_none()
                    .max_h(px(50.))
                    .w_full()
                    .py(px(4.))
                    .overflow_y_chained()
                    .track_scroll(&self.inner)
                    .scrollbar()
                    .child(div().flex_none().h(px(rows)).w_full()),
            };
            let page = div()
                .id("outer")
                .flex()
                .flex_col()
                .w(px(200.))
                .h(px(100.))
                .child(top)
                .child(inner)
                .child(div().flex_none().h(px(300.)).w_full());
            div().w(px(200.)).h(px(100.)).map(|frame| {
                if self.component {
                    frame.child(page.overflow_y_scrollbar())
                } else {
                    frame.child(page.overflow_y_scroll())
                }
            })
        }
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    /// One wheel notch at `y`; negative `lines` scroll down.
    fn wheel(cx: &mut VisualTestContext, y: f32, lines: f32) {
        let position = point(px(100.), px(y));
        cx.simulate_mouse_move(position, None, Modifiers::none());
        cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Lines(point(0., lines)),
            ..Default::default()
        });
        draw(cx);
    }

    /// The inner area's offset and where the page's top is drawn.
    fn positions(cx: &mut VisualTestContext, view: &Entity<Nested>) -> (f32, f32) {
        cx.update(|_, cx| {
            let view = view.read(cx);
            (view.inner.offset().y.as_f32(), view.page_top.get())
        })
    }

    fn nested(
        cx: &mut TestAppContext,
        component: bool,
    ) -> (Entity<Nested>, &mut VisualTestContext) {
        with_list(cx, component, None)
    }

    fn with_list(
        cx: &mut TestAppContext,
        component: bool,
        list: Option<f32>,
    ) -> (Entity<Nested>, &mut VisualTestContext) {
        cx.update(gpui_component::init);
        let (view, window) = cx.add_window_view(|_, _| Nested {
            inner: ScrollHandle::new(),
            page_top: Rc::default(),
            component,
            list,
        });
        draw(window);
        (view, window)
    }

    /// Wheels down over the inner area (its top 20 px show at 80..100 while the page is at its top) until the
    /// page moves, and checks the inner area went to its end first.
    fn scroll_down_through(component: bool, cx: &mut TestAppContext) {
        let (view, cx) = nested(cx, component);
        wheel(cx, 90.0, -1.0);
        let (inner, top) = positions(cx, &view);
        assert!(inner < 0.0, "the inner area kept still: {inner}");
        assert_eq!(top, 0.0, "the page moved with the inner area");
        while positions(cx, &view).0 > -100.0 {
            wheel(cx, 90.0, -1.0);
            assert_eq!(
                positions(cx, &view).1,
                0.0,
                "the page moved before the inner end"
            );
        }
        wheel(cx, 90.0, -1.0);
        assert!(
            positions(cx, &view).1 < 0.0,
            "the page stayed put at the inner end"
        );
        assert_eq!(positions(cx, &view).0, -100.0);
    }

    #[gpui::test]
    fn the_inner_area_scrolls_to_its_end_then_the_page(cx: &mut TestAppContext) {
        scroll_down_through(false, cx);
    }

    #[gpui::test]
    fn inside_a_gpui_component_page_the_wheel_goes_on_too(cx: &mut TestAppContext) {
        scroll_down_through(true, cx);
    }

    #[gpui::test]
    fn at_the_inner_top_an_upward_wheel_scrolls_the_page(cx: &mut TestAppContext) {
        for component in [false, true] {
            let (view, cx) = nested(cx, component);
            // Over the page's top part: the page moves until the inner area is under (100, 20).
            while positions(cx, &view).1 > -60.0 {
                wheel(cx, 20.0, -1.0);
            }
            let (inner, top) = positions(cx, &view);
            assert_eq!(inner, 0.0);
            wheel(cx, 20.0, 1.0);
            assert!(positions(cx, &view).1 > top, "component {component}");
            assert_eq!(positions(cx, &view).0, 0.0);
        }
    }

    #[gpui::test]
    fn a_short_padded_list_with_a_scrollbar_passes_the_first_wheel_on(cx: &mut TestAppContext) {
        // 30 px of rows and 8 px of padding fit in 50 px.
        let (view, cx) = with_list(cx, false, Some(30.0));
        let max = cx.update(|_, cx| view.read(cx).inner.max_offset().y.as_f32());
        assert_eq!(max, 0.0);
        wheel(cx, 90.0, -1.0);
        assert!(positions(cx, &view).1 < 0.0, "the page stayed put");
    }

    #[gpui::test]
    fn a_list_that_just_fits_with_its_padding_does_not_scroll(cx: &mut TestAppContext) {
        let (view, cx) = with_list(cx, false, Some(42.0));
        assert_eq!(
            cx.update(|_, cx| view.read(cx).inner.max_offset().y.as_f32()),
            0.0
        );
        let (view, cx) = with_list(cx, false, Some(43.0));
        assert_eq!(
            cx.update(|_, cx| view.read(cx).inner.max_offset().y.as_f32()),
            1.0
        );
    }

    #[gpui::test]
    fn a_long_list_scrolls_to_its_last_row_and_padding(cx: &mut TestAppContext) {
        let (view, cx) = with_list(cx, false, Some(150.0));
        assert_eq!(
            cx.update(|_, cx| view.read(cx).inner.max_offset().y.as_f32()),
            108.0
        );
        wheel(cx, 90.0, -1.0);
        let (inner, top) = positions(cx, &view);
        assert!(inner < 0.0, "the list kept still: {inner}");
        assert_eq!(top, 0.0, "the page moved with the list");
    }

    #[gpui::test]
    fn the_scrollbar_stays_put_while_the_rows_scroll(cx: &mut TestAppContext) {
        let (view, cx) = with_list(cx, false, Some(150.0));
        let before = cx.debug_bounds("scrollbar-overlay").expect("a scrollbar");
        wheel(cx, 90.0, -1.0);
        assert!(positions(cx, &view).0 < 0.0);
        assert_eq!(cx.debug_bounds("scrollbar-overlay"), Some(before));
    }

    #[gpui::test]
    fn a_sideways_swipe_does_not_scroll_the_area(cx: &mut TestAppContext) {
        for list in [None, Some(150.0)] {
            let (view, cx) = with_list(cx, false, list);
            let position = point(px(100.), px(90.));
            cx.simulate_mouse_move(position, None, Modifiers::none());
            cx.simulate_event(ScrollEvent {
                position,
                delta: ScrollDelta::Lines(point(-1., 0.)),
                ..Default::default()
            });
            draw(cx);
            assert_eq!(positions(cx, &view).0, 0.0, "{list:?}");
        }
    }
}
