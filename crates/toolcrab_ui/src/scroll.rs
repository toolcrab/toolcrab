//! A vertical scroll area that sits inside another one and hands the wheel on at its ends.
//!
//! Every inner vertical scroll area of the app goes through [`ChainScroll::overflow_y_chained`],
//! so the wheel over it moves it while it can move, and the area around it after that.
//! [`hand_off_wheel`] does the same for any other area that implements [`WheelArea`].
//!
//! Such an area also brings a [`crate::failure_line::failure_line`] into view that appears in it
//! while it is on screen. An area that does not hand the wheel on does so through
//! [`ChainScroll::overflow_y_revealing`], and a gpui list through [`RevealingRows`].

use gpui::{
    AnyElement, App, Bounds, DispatchPhase, Div, Element, ElementId, GlobalElementId, Hitbox,
    HitboxBehavior, HitboxId, InspectorElementId, InteractiveElement, IntoElement, LayoutId,
    ListState, ParentElement, Pixels, ScrollEvent, ScrollHandle, Stateful,
    StatefulInteractiveElement, StyleRefinement, Styled, Window, div, point, px,
};
use gpui_component::scroll::ScrollableElement;
use std::{cell::Cell, mem, rc::Rc};

/// Left over at an end, less than this is too little to see: the wheel goes on.
const EDGE: f32 = 0.5;

/// The component's space between a popover's edge and its content.
pub const POPOVER_PADDING: f32 = 12.0;
/// The least space the component keeps between a popover and the window's edge.
pub const POPOVER_MARGIN: f32 = 8.0;

/// The most height the content of a popover takes, so that the whole popover fits in `window`
/// with the component's margin; 0 when there is no room. Content that is higher has to scroll.
pub fn popover_room(window: &Window) -> f32 {
    room_in(
        window.viewport_size().height.as_f32(),
        window.client_inset().unwrap_or_default().as_f32(),
    )
}

/// [`popover_room`] in a window `height` tall whose own frame takes `frame` on each side.
fn room_in(height: f32, frame: f32) -> f32 {
    (height - 2.0 * (frame + POPOVER_MARGIN + POPOVER_PADDING)).max(0.0)
}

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

/// How far content at `asked` moves so that an area at `seen` shows it: as little as possible, and
/// to its top when it is higher than the area.
fn reveal_by(asked: Bounds<Pixels>, seen: Bounds<Pixels>) -> Pixels {
    if asked.top() < seen.top() || asked.size.height > seen.size.height {
        seen.top() - asked.top()
    } else {
        (seen.bottom() - asked.bottom()).min(px(0.))
    }
}

thread_local! {
    /// What asked to be shown in the innermost area whose content is being prepainted; `None`
    /// outside every such area.
    static ASKED: Cell<Option<Option<Bounds<Pixels>>>> = const { Cell::new(None) };
}

/// Asks the innermost [`ChainedScroll`] or [`RevealingRow`] around to show `bounds`; nothing
/// happens without one, or when it was not drawn in the frame before. The first of several
/// requests counts. Call it in `prepaint`.
pub(crate) fn ask_to_reveal(bounds: Bounds<Pixels>) {
    ASKED.set(ASKED.get().map(|asked| asked.or(Some(bounds))));
}

/// The mark of an area or a row that was drawn.
struct Drawn;

/// Whether what has the id `id` was drawn in the frame before; marks it as drawn in this one.
fn was_drawn(id: &GlobalElementId, window: &mut Window) -> bool {
    window.with_element_state(id, |before: Option<Drawn>, _| (before.is_some(), Drawn))
}

/// What asked to be shown while some content was prepainted.
struct Requests {
    /// Asked of gpui before that content.
    earlier: Option<Bounds<Pixels>>,
    /// Asked with [`ask_to_reveal`] in it.
    line: Option<Bounds<Pixels>>,
    /// Asked of gpui in it.
    inside: Option<Bounds<Pixels>>,
}

impl Requests {
    /// Prepaints some content with `prepaint`; no request in it reaches what is around.
    fn catch(window: &mut Window, prepaint: impl FnOnce(&mut Window)) -> Self {
        let earlier = window.take_autoscroll();
        let around = ASKED.replace(Some(None));
        prepaint(window);
        Self {
            earlier,
            line: ASKED.replace(around).flatten(),
            inside: window.take_autoscroll(),
        }
    }

    /// Asks the areas around, a gpui list too, for `shown`, the part of the line that the content
    /// will show; without it, passes on what the content asked of gpui.
    fn pass_on(self, shown: Option<Bounds<Pixels>>, window: &mut Window) {
        if let Some(shown) = shown {
            ask_to_reveal(shown);
        }
        self.pass_to_gpui(shown.or(self.inside), window);
    }

    /// Asks gpui for `asked`, unless something before the content asked first.
    fn pass_to_gpui(&self, asked: Option<Bounds<Pixels>>, window: &mut Window) {
        if let Some(asked) = self.earlier.or(asked) {
            window.request_autoscroll(asked);
        }
    }
}

/// The part of `line` that an area at `seen` shows once its content has moved by `by`.
fn part_shown(mut line: Bounds<Pixels>, by: Pixels, seen: Bounds<Pixels>) -> Bounds<Pixels> {
    line.origin.y += by;
    line.intersect(&seen)
}

/// Prepaints the content of `area`, which has the id `id`, with `prepaint`. When something in it
/// asked to be shown and the area was drawn in the frame before, scrolls the area to it from the
/// next frame on, and asks the areas around, a gpui list too, for the part that this one will
/// show.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
fn reveal_asked(
    area: &ScrollHandle,
    id: Option<&GlobalElementId>,
    window: &mut Window,
    prepaint: impl FnOnce(&mut Window),
) {
    let on_screen = id.is_some_and(|id| was_drawn(id, window));
    let requests = Requests::catch(window, prepaint);
    let shown = requests.line.filter(|_| on_screen).map(|line| {
        let seen = area.bounds();
        let before = area.scroll_y();
        let after = (before + reveal_by(line, seen)).clamp(-area.max_scroll_y(), px(0.));
        if after != before {
            area.set_scroll_y(after);
            window.request_animation_frame();
        }
        part_shown(line, after - before, seen)
    });
    requests.pass_on(shown, window);
}

/// The rows of one gpui list, as built for one frame: the list scrolls to a
/// [`crate::failure_line::failure_line`] that appears in a row which was drawn in the frame
/// before, or whose text changes there. A line drawn first together with its row moves nothing.
/// Of several new lines in the rows the first one is shown, and of a line higher than the list its
/// top. Make one for each list when the view is rendered, and put every row through
/// [`Self::row`]. [`crate::rows::Rows`] and [`crate::settings_page::PageSpec`] do so themselves.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
#[derive(Clone, Default)]
pub struct RevealingRows {
    /// The first line that asked, where it was before the list scrolled.
    asked: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The height of the list; `None`: what its rows are clipped to.
    height: Rc<Cell<Option<Pixels>>>,
}

impl RevealingRows {
    /// `row` as a row of the list, laid out as without it. `id` tells the row from the others
    /// under the same parent and stays with it when it changes its place. A failure line in it
    /// asks no area around the list.
    pub fn row(&self, id: impl Into<ElementId>, row: impl IntoElement) -> RevealingRow {
        RevealingRow {
            id: id.into(),
            rows: self.clone(),
            child: row.into_any_element(),
        }
    }

    /// Prepaints `list`, which draws these rows, with `prepaint`, then asks the areas around it
    /// for the part of the line that the list shows. Whether a line asked.
    pub(crate) fn prepaint_list(
        &self,
        list: &ListState,
        window: &mut Window,
        prepaint: impl FnOnce(&mut Window),
    ) -> bool {
        self.height.set(Some(list.viewport_bounds().size.height));
        let requests = Requests::catch(window, prepaint);
        let seen = list.viewport_bounds();
        let shown = (self.asked.take()).map(|line| part_shown(line, reveal_by(line, seen), seen));
        requests.pass_on(shown, window);
        shown.is_some()
    }

    /// Prepaints the row `id` with `prepaint`, and asks the list for the line that asked in it.
    fn prepaint_row(&self, id: ElementId, window: &mut Window, prepaint: impl FnOnce(&mut Window)) {
        let on_screen = window.with_global_id(id, was_drawn);
        let requests = Requests::catch(window, prepaint);
        let asked = match requests.line.filter(|_| on_screen) {
            None => requests.inside,
            Some(_) if self.asked.get().is_some() => None,
            Some(mut line) => {
                self.asked.set(Some(line));
                let height = self.height.get();
                let height = height.unwrap_or_else(|| window.content_mask().bounds.size.height);
                line.size.height = line.size.height.min(height);
                Some(line)
            }
        };
        requests.pass_to_gpui(asked, window);
    }
}

/// A row of a gpui list; see [`RevealingRows::row`].
pub struct RevealingRow {
    id: ElementId,
    rows: RevealingRows,
    child: AnyElement,
}

impl IntoElement for RevealingRow {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for RevealingRow {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let child = &mut self.child;
        self.rows.prepaint_row(self.id.clone(), window, |window| {
            child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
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

/// [`ChainScroll::overflow_y_chained`] for the stateful div a vertical scroll area is made of.
pub trait ChainScroll {
    /// As `overflow_y_scroll`, but at its top or bottom the wheel scrolls the area around it.
    /// Keep text inputs out of it: one that scrolls takes the wheel before this area sees it.
    fn overflow_y_chained(self) -> ChainedScroll;

    /// As `overflow_y_scroll`, but it brings into view a failure line that appears in it, as
    /// [`Self::overflow_y_chained`] does too. It takes the wheel as `overflow_y_scroll` does, so
    /// text inputs may be in it. An area that shows several pages in turn needs an id for each:
    /// else the lines of a page just opened count as new.
    fn overflow_y_revealing(self) -> ChainedScroll;
}

impl ChainScroll for Stateful<Div> {
    fn overflow_y_chained(self) -> ChainedScroll {
        ChainedScroll::new(self, true)
    }

    fn overflow_y_revealing(self) -> ChainedScroll {
        ChainedScroll::new(self, false)
    }
}

/// A vertical scroll area that brings a new failure line into view and may let the wheel go on at
/// its ends; see [`ChainScroll`].
pub struct ChainedScroll {
    id: Option<ElementId>,
    content: Option<Stateful<Div>>,
    handle: Option<ScrollHandle>,
    scrollbar: bool,
    hands_off_wheel: bool,
}

impl ChainedScroll {
    fn new(mut content: Stateful<Div>, hands_off_wheel: bool) -> Self {
        Self {
            id: content.interactivity().element_id.clone(),
            content: Some(content),
            handle: None,
            scrollbar: false,
            hands_off_wheel,
        }
    }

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

    /// Decision record: `docs/adr/0057-gpui-and-toolkit-workarounds.md`.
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
            .track_scroll(&handle);
        if self.hands_off_wheel {
            content = content.restrict_scroll_to_axis();
        }
        let mut child = if self.scrollbar {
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
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Layout,
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        reveal_asked(&layout.handle, id, window, |window| {
            layout.child.prepaint(window, cx);
        });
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
        if self.hands_off_wheel {
            hand_off_wheel(layout.handle.clone(), hitbox.id, window);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clicks::TriggerOnFirstClick as _;
    use gpui::{
        Context, Entity, Modifiers, Render, ScrollDelta, TestAppContext, VisualTestContext, canvas,
        div, point, prelude::FluentBuilder as _,
    };
    use gpui_component::{button::Button, popover::Popover};
    use std::rc::Rc;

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

    #[test]
    fn the_room_in_a_popover_is_the_window_less_its_frame_margins_and_paddings() {
        for (height, frame, room) in [
            (220.0, 0.0, 180.0),
            (220.0, 12.0, 156.0),
            (41.0, 0.0, 1.0),
            (40.0, 0.0, 0.0),
            (39.0, 0.0, 0.0),
            (41.0, 1.0, 0.0),
            (0.0, 0.0, 0.0),
        ] {
            assert_eq!(room_in(height, frame), room, "{height}, {frame}");
        }
    }

    /// An open popover at the bottom of the window, whose content of `rows` takes at most
    /// [`popover_room`].
    struct Listed {
        rows: f32,
    }

    impl Render for Listed {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let rows = self.rows;
            let popover = Popover::new("popover")
                .anchor(gpui::Anchor::TopLeft)
                .trigger_on_first_click(Button::new("trigger").label("Open"))
                .open(true)
                .content(move |_, window, _| {
                    div()
                        .id("list")
                        .debug_selector(|| "list".into())
                        .w(px(100.))
                        .max_h(px(popover_room(window)))
                        .overflow_y_scroll()
                        .child(div().flex_none().h(px(rows)))
                });
            div().size_full().flex().items_end().child(popover)
        }
    }

    #[gpui::test]
    fn a_popover_s_list_is_cut_only_past_its_room_and_the_component_keeps_its_margin(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_component::init);
        let height = 220.0;
        let room = 180.0;
        for (rows, drawn) in [
            (30.0, 30.0),
            (room - 1.0, room - 1.0),
            (room, room),
            (room + 1.0, room),
            (900.0, room),
        ] {
            let (_, cx) = cx.add_window_view(|_, _| Listed { rows });
            cx.simulate_resize(gpui::size(px(400.), px(height)));
            draw(cx);
            draw(cx);
            let list = cx.debug_bounds("list").expect("the list");
            assert_eq!(list.size.height.as_f32(), drawn, "{rows}");
            let below = height - list.bottom().as_f32() - POPOVER_PADDING;
            assert_eq!(below, POPOVER_MARGIN, "{rows}: {list:?}");
            let left = list.left().as_f32() - POPOVER_PADDING;
            assert_eq!(left, POPOVER_MARGIN, "{rows}: {list:?}");
            let above = list.top().as_f32() - POPOVER_PADDING;
            assert!(above >= POPOVER_MARGIN, "{rows}: {list:?}");
        }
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
