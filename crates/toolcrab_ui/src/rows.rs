//! A virtual list of rows: only the rows in view (and a little around them) are built each frame,
//! however long the list is.
//!
//! [`Rows`] lives on the view and follows the rows by key ([`Rows::sync`]); [`Rows::list`] draws
//! them with gpui's [`list`]. Inside another scroll area the wheel moves the list while it can
//! move and the area around it after that, as [`crate::scroll::ChainScroll`] does for a div.

use crate::scroll::{WheelArea, hand_off_wheel};
use gpui::{
    AnyElement, App, Bounds, Element, ElementId, FocusHandle, FollowMode, GlobalElementId, Hitbox,
    HitboxBehavior, InspectorElementId, IntoElement, LayoutId, List, ListAlignment, ListOffset,
    ListState, ParentElement, Pixels, StyleRefinement, Styled, Window, div, list, px,
};
use gpui_component::scroll::ScrollableElement;
use std::{cell::Cell, mem, ops::RangeInclusive, rc::Rc};

/// Built beyond each end of the view, so rows do not pop in while scrolling.
const OVERDRAW: Pixels = px(200.);

/// What a row may lack to be in view: sums of heights are not exact.
const SLACK: Pixels = px(0.5);

/// Whether `rows` without the `space` after the last one are in a view `view` tall, of a list with
/// rows of these `heights` scrolled to `top`. A place past the end counts as the end, where gpui
/// puts it when it draws the list.
fn is_in_view(
    rows: RangeInclusive<usize>,
    heights: &[Pixels],
    space: Pixels,
    top: ListOffset,
    view: Pixels,
) -> bool {
    let above = |row: usize| {
        let rows = heights.iter().take(row);
        rows.fold(px(0.), |sum, height| sum + *height)
    };
    let end = (above(heights.len()) - view).max(px(0.));
    let top = (above(top.item_ix) + top.offset_in_item).min(end);
    let bottom = above(*rows.end() + 1) - space;
    above(*rows.start()) + SLACK >= top && bottom <= top + view + SLACK
}

/// A list as the wheel sees it: counts the turns that move it.
struct CountedWheel {
    list: ListState,
    moves: Rc<Cell<usize>>,
}

impl WheelArea for CountedWheel {
    fn scroll_y(&self) -> Pixels {
        self.list.scroll_y()
    }

    fn max_scroll_y(&self) -> Pixels {
        self.list.max_scroll_y()
    }

    fn set_scroll_y(&self, y: Pixels) {
        self.moves.set(self.moves.get() + 1);
        self.list.set_scroll_y(y);
    }
}

/// The state of a virtual list, kept on the view across frames.
///
/// `K` identifies a row (an entity id, a path): [`Rows::sync`] compares keys to tell which rows
/// were added or removed, so the scroll position stays on the same rows.
pub struct Rows<K> {
    state: ListState,
    row_height: Pixels,
    keys: Vec<K>,
    /// The width the height hint was last given at; gpui forgets measured heights and hints when
    /// the list's width changes.
    hinted_width: Rc<Cell<Option<Pixels>>>,
    /// The row kept built while it holds the focus ([`Rows::keep_focused`]).
    focused: Option<(usize, FocusHandle)>,
    wheel_moves: Rc<Cell<usize>>,
}

impl<K: PartialEq> Rows<K> {
    /// An empty list whose rows are about `row_height` tall (gap included). The height stands in
    /// for rows not built yet, so the scrollbar and jumps to far rows are about right.
    pub fn new(row_height: Pixels) -> Self {
        Self {
            state: ListState::new(0, ListAlignment::Top, OVERDRAW),
            row_height,
            keys: Vec::new(),
            hinted_width: Rc::default(),
            focused: None,
            wheel_moves: Rc::default(),
        }
    }

    /// How many rows the list has.
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Whether the list has no rows.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// The keys of the rows, in order, as last synced.
    pub fn keys(&self) -> &[K] {
        &self.keys
    }

    /// Takes the rows' keys after the rows changed; returns whether anything changed.
    ///
    /// The view stays on the row at its top, found by key: rows added, removed or reordered
    /// around it move it on screen by as much as they move it in the list (with duplicate keys,
    /// the first row with that key). If that row is gone, the view goes to the first changed
    /// row. A list at its very top stays at its top (new rows there show), and a list following
    /// its tail keeps following it. Costs a pass or two over the keys: call it when the rows
    /// change, not on every frame.
    pub fn sync(&mut self, keys: Vec<K>) -> bool {
        if keys == self.keys {
            return false;
        }
        let following = self.state.is_following_tail();
        let anchor = self.state.logical_scroll_top();
        let at_top = !following && anchor == ListOffset::default();
        let prefix = self
            .keys
            .iter()
            .zip(&keys)
            .take_while(|(old, new)| old == new)
            .count();
        let (old_rest, new_rest) = (&self.keys[prefix..], &keys[prefix..]);
        // One run removed and rows added at the end, as a log that drops its oldest lines: two
        // splices keep the measured heights of the rows after the run; one would drop them all.
        let cut = new_rest.first().and_then(|first| {
            let cut = old_rest.iter().skip(1).position(|old| old == first)? + 1;
            new_rest.starts_with(&old_rest[cut..]).then_some(cut)
        });
        let (replaced, added) = if let Some(cut) = cut {
            self.state.splice(prefix..prefix + cut, 0);
            let kept = self.keys.len() - cut;
            self.state.splice(kept..kept, keys.len() - kept);
            (prefix..prefix + cut, 0)
        } else {
            let room = old_rest.len().min(new_rest.len());
            let suffix = old_rest
                .iter()
                .rev()
                .zip(new_rest.iter().rev())
                .take(room)
                .take_while(|(old, new)| old == new)
                .count();
            let replaced = prefix..self.keys.len() - suffix;
            let added = keys.len() - prefix - suffix;
            self.state.splice(replaced.clone(), added);
            (replaced, added)
        };
        if let Some((ix, handle)) = self.focused.take() {
            self.focused = if replaced.contains(&ix) {
                // The splice dropped the row's handle: mark the row again where its key went.
                let found = keys.iter().position(|key| *key == self.keys[ix]);
                found.map(|ix| {
                    self.set_focus_handle(ix, Some(handle.clone()));
                    (ix, handle)
                })
            } else if ix >= replaced.end {
                Some((ix - replaced.len() + added, handle))
            } else {
                Some((ix, handle))
            };
        }
        // New rows come without a height hint and would count as 0 px until built.
        self.state.clone().with_uniform_item_height(self.row_height);
        if at_top {
            self.state.scroll_to(ListOffset::default());
        } else if !following
            && replaced.contains(&anchor.item_ix)
            && let Some(item_ix) = keys
                .iter()
                .position(|key| *key == self.keys[anchor.item_ix])
        {
            // gpui moves an anchor inside a splice to the splice's start.
            self.state.scroll_to(ListOffset { item_ix, ..anchor });
        }
        self.keys = keys;
        true
    }

    /// Keeps `row` (its index and the focus handle of the field in it) built while that field
    /// holds the focus, even far out of view, so typing in it goes on; `None` lets the marked
    /// row go. The mark follows the row through [`Rows::sync`]. A row marked or unmarked is
    /// measured again when next built.
    pub fn keep_focused(&mut self, row: Option<(usize, FocusHandle)>) {
        let row = row.filter(|(ix, _)| *ix < self.keys.len());
        if row == self.focused {
            return;
        }
        if let Some((ix, _)) = self.focused.take() {
            self.set_focus_handle(ix, None);
        }
        if let Some((ix, handle)) = &row {
            self.set_focus_handle(*ix, Some(handle.clone()));
        }
        self.state.clone().with_uniform_item_height(self.row_height);
        self.focused = row;
    }

    /// Gives row `ix` a focus handle or takes it away, keeping the view where it is; the row
    /// loses its height hint.
    fn set_focus_handle(&self, ix: usize, handle: Option<FocusHandle>) {
        let top = self.state.logical_scroll_top();
        self.state.splice_focusable(ix..ix + 1, [handle]);
        // gpui moves an anchor inside a splice to the splice's start, dropping its offset.
        if top.item_ix == ix {
            self.state.scroll_to(top);
        }
    }

    /// Measures row `ix` again when it is next built, keeping its last height until then. Call
    /// it when a row's height changes while it may be out of view.
    pub fn remeasure(&self, ix: usize) {
        if ix < self.keys.len() {
            self.state.remeasure_items(ix..ix + 1);
        }
    }

    /// Scrolls just enough to show row `ix` whole. Redraw the view after it.
    pub fn reveal(&self, ix: usize) {
        self.state.scroll_to_reveal_item(ix);
    }

    /// Shows `rows`: moves nothing while they are in view where the list stands now, else puts row
    /// `first` at the top, also when they do not fit under it; true when it scrolled. Unlike
    /// [`Rows::reveal`] exact also for rows not built yet: `heights` has the height of each row of
    /// the list, the space after it included, and `space` is the one after the last of `rows`.
    /// Redraw the view after it.
    pub fn show(
        &self,
        rows: RangeInclusive<usize>,
        first: usize,
        heights: &[Pixels],
        space: Pixels,
    ) -> bool {
        let top = self.state.logical_scroll_top();
        let view = self.state.viewport_bounds().size.height;
        if is_in_view(rows, heights, space, top, view) {
            return false;
        }
        self.state.scroll_to(ListOffset {
            item_ix: first,
            offset_in_item: px(0.),
        });
        true
    }

    /// How many turns of the wheel have moved the list so far.
    pub fn wheel_moves(&self) -> usize {
        self.wheel_moves.get()
    }

    /// Scrolls to the first row. Redraw the view after it.
    pub fn to_top(&self) {
        self.state.scroll_to(ListOffset::default());
    }

    /// Scrolls to the end and follows it from now on: while the view is at the end, rows added
    /// there keep it at the end; scrolled away, it stays put until scrolled back to the end.
    pub fn follow_tail(&self) {
        self.state.set_follow_mode(FollowMode::Tail);
    }

    /// The list element; `render_row` builds row `ix` and is called only for rows in or near the
    /// view. Give the element a height (`flex_1().min_h_0()`, `h(..)`): it has none of its own.
    /// Padding on it goes around the scrolling rows; space between rows belongs to the rows.
    pub fn list(
        &self,
        render_row: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> RowList {
        RowList {
            state: self.state.clone(),
            row_height: self.row_height,
            hinted_width: self.hinted_width.clone(),
            wheel_moves: self.wheel_moves.clone(),
            list: Some(list(self.state.clone(), render_row)),
            style: StyleRefinement::default(),
            scrollbar: false,
        }
    }
}

/// The element of a [`Rows`] list; see [`Rows::list`].
pub struct RowList {
    state: ListState,
    row_height: Pixels,
    hinted_width: Rc<Cell<Option<Pixels>>>,
    wheel_moves: Rc<Cell<usize>>,
    list: Option<List>,
    style: StyleRefinement,
    scrollbar: bool,
}

impl RowList {
    /// Shows a scrollbar over the rows' right edge.
    pub fn scrollbar(mut self) -> Self {
        self.scrollbar = true;
        self
    }
}

impl Styled for RowList {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl IntoElement for RowList {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for RowList {
    type RequestLayoutState = AnyElement;
    type PrepaintState = Hitbox;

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
    ) -> (LayoutId, AnyElement) {
        let list = self.list.take().expect("an element is laid out once");
        let mut frame = div();
        *frame.style() = mem::take(&mut self.style);
        let frame = frame
            .relative()
            .flex()
            .flex_col()
            .child(list.flex_1().min_h_0());
        let mut child = if self.scrollbar {
            frame.vertical_scrollbar(&self.state).into_any_element()
        } else {
            frame.into_any_element()
        };
        (child.request_layout(window, cx), child)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        child: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        child.prepaint(window, cx);
        let width = self.state.viewport_bounds().size.width;
        if self.hinted_width.get() != Some(width) {
            self.state.clone().with_uniform_item_height(self.row_height);
            self.hinted_width.set(Some(width));
        }
        hitbox
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        child: &mut AnyElement,
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        child.paint(window, cx);
        let area = CountedWheel {
            list: self.state.clone(),
            moves: self.wheel_moves.clone(),
        };
        hand_off_wheel(area, hitbox.id, window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        Context, Entity, Modifiers, Render, ScrollDelta, ScrollEvent, TestAppContext,
        VisualTestContext, canvas, point, prelude::FluentBuilder as _,
    };
    use gpui::{InteractiveElement as _, StatefulInteractiveElement as _};
    use std::cell::RefCell;

    const ROW: f32 = 15.0;
    const MANY: u64 = 10_000;

    fn keys(range: std::ops::Range<u64>) -> Vec<u64> {
        range.collect()
    }

    fn rows(range: std::ops::Range<u64>) -> Rows<u64> {
        let mut rows = Rows::new(px(ROW));
        rows.sync(keys(range));
        rows
    }

    fn top(rows: &Rows<u64>) -> ListOffset {
        rows.state.logical_scroll_top()
    }

    fn at(item_ix: usize, offset: f32) -> ListOffset {
        ListOffset {
            item_ix,
            offset_in_item: px(offset),
        }
    }

    #[test]
    fn unchanged_keys_change_nothing() {
        let mut rows = rows(0..100);
        rows.state.scroll_to(at(40, 3.0));
        assert!(!rows.sync(keys(0..100)));
        assert_eq!(top(&rows), at(40, 3.0));
        assert_eq!(rows.state.item_count(), 100);
    }

    #[test]
    fn rows_added_above_while_at_the_top_show() {
        for scrolled_once in [false, true] {
            let mut rows = rows(0..100);
            if scrolled_once {
                rows.state.scroll_to(at(0, 0.0));
            }
            let mut new = vec![1000, 1001, 1002];
            new.extend(0..100);
            assert!(rows.sync(new));
            assert_eq!(rows.len(), 103);
            assert_eq!(top(&rows), at(0, 0.0), "{scrolled_once}");
        }
    }

    #[test]
    fn rows_added_above_while_scrolled_keep_the_view_on_the_same_rows() {
        let mut rows = rows(0..100);
        rows.state.scroll_to(at(40, 3.0));
        let mut new = vec![500, 501, 502];
        new.extend(0..100);
        assert!(rows.sync(new));
        assert_eq!(top(&rows), at(43, 3.0));
        assert_eq!(rows.state.item_count(), 103);
    }

    #[test]
    fn rows_added_below_the_view_leave_it_alone() {
        let mut rows = rows(0..100);
        rows.state.scroll_to(at(40, 3.0));
        rows.sync(keys(0..150));
        assert_eq!(top(&rows), at(40, 3.0));
        assert_eq!(rows.state.item_count(), 150);
    }

    #[test]
    fn removing_the_top_row_in_view_moves_the_view_to_the_next_one() {
        let mut rows = rows(0..100);
        rows.state.scroll_to(at(40, 3.0));
        rows.sync((0..100).filter(|&k| k != 40).collect());
        assert_eq!(top(&rows), at(40, 0.0));
        assert_eq!(rows.keys()[40], 41);
        assert_eq!(rows.state.item_count(), 99);
    }

    #[test]
    fn removing_rows_above_the_view_keeps_it_on_the_same_rows() {
        let mut rows = rows(0..100);
        rows.state.scroll_to(at(40, 3.0));
        rows.sync(keys(10..100));
        assert_eq!(top(&rows), at(30, 3.0));
    }

    #[test]
    fn a_middle_row_replaced_is_one_splice_of_one() {
        let mut rows = rows(0..100);
        rows.state.scroll_to(at(40, 3.0));
        let mut new = keys(0..100);
        new[70] = 7000;
        rows.sync(new);
        assert_eq!(top(&rows), at(40, 3.0));
        assert_eq!(rows.state.item_count(), 100);
    }

    #[test]
    fn repeated_keys_at_both_ends_do_not_overlap() {
        // [1, 1] → [1, 1, 1]: the common prefix and suffix must not count the same rows twice.
        let mut rows = rows(0..0);
        rows.sync(vec![1, 1]);
        rows.sync(vec![1, 1, 1]);
        assert_eq!(rows.state.item_count(), 3);
        rows.sync(vec![1]);
        assert_eq!(rows.state.item_count(), 1);
    }

    #[test]
    fn oldest_rows_dropped_and_new_ones_added_keep_the_view_on_the_same_rows() {
        let mut rows = rows(0..100);
        rows.state.scroll_to(at(40, 3.0));
        assert!(rows.sync(keys(10..110)));
        assert_eq!(top(&rows), at(30, 3.0));
        assert_eq!(rows.state.item_count(), 100);
        // A fixed first row stays; the run after it drops, as a capped log with a header.
        let mut old = vec![9999];
        old.extend(10..110);
        rows.sync(old);
        rows.state.scroll_to(at(50, 1.0));
        let mut new = vec![9999];
        new.extend(15..120);
        rows.sync(new);
        assert_eq!(top(&rows), at(45, 1.0));
        assert_eq!(rows.state.item_count(), 106);
        // The row on top dropped: the view moves to the first row kept after the run.
        rows.sync(keys(60..130));
        assert_eq!(top(&rows), at(0, 0.0));
        assert_eq!(rows.keys()[0], 60);
        assert_eq!(rows.state.item_count(), 70);
    }

    #[test]
    fn all_rows_replaced_empty_and_one_row() {
        let mut rows = rows(0..100);
        rows.state.scroll_to(at(40, 3.0));
        rows.sync(keys(200..250));
        assert_eq!(rows.state.item_count(), 50);
        assert_eq!(top(&rows), at(0, 0.0));
        rows.sync(Vec::new());
        assert!(rows.is_empty());
        assert_eq!(rows.state.item_count(), 0);
        rows.sync(vec![9]);
        assert_eq!(rows.state.item_count(), 1);
        assert_eq!(top(&rows), at(0, 0.0));
    }

    fn with(head: &[u64], rest: impl IntoIterator<Item = u64>) -> Vec<u64> {
        head.iter().copied().chain(rest).collect()
    }

    #[test]
    fn a_row_added_above_and_one_dropped_below_keep_the_view_on_the_same_rows() {
        // A capped history: a new row on top, the oldest one at the end drops.
        let mut rows = rows(0..100);
        rows.state.scroll_to(at(40, 3.0));
        assert!(rows.sync(with(&[1000], 0..99)));
        assert_eq!(top(&rows), at(41, 3.0));
        assert_eq!(rows.state.item_count(), 100);
        // At the very top, the new row shows.
        let mut rows = self::rows(0..100);
        rows.sync(with(&[1000], 0..99));
        assert_eq!(top(&rows), at(0, 0.0));
    }

    #[test]
    fn a_row_from_below_moved_to_the_top_keeps_the_view_on_the_same_rows() {
        let mut rows = rows(0..100);
        rows.state.scroll_to(at(40, 3.0));
        rows.sync(with(&[70], (0..100).filter(|&k| k != 70)));
        assert_eq!(top(&rows), at(41, 3.0));
        assert_eq!(rows.keys()[41], 40);
    }

    #[test]
    fn the_row_on_top_moved_takes_the_view_with_it() {
        let mut rows = rows(0..100);
        rows.state.scroll_to(at(40, 3.0));
        let mut swapped = keys(0..100);
        swapped.swap(40, 60);
        rows.sync(swapped);
        assert_eq!(top(&rows), at(60, 3.0));
        // Pinned: it moves to the first place.
        rows.sync(with(&[40], (0..100).filter(|&k| k != 40)));
        assert_eq!(top(&rows), at(0, 3.0));
    }

    #[test]
    fn the_row_on_top_removed_in_a_reorder_sends_the_view_to_the_first_change() {
        let mut rows = rows(0..100);
        rows.state.scroll_to(at(40, 3.0));
        rows.sync(with(&[1000], (0..99).filter(|&k| k != 40)));
        assert_eq!(top(&rows), at(0, 0.0));
        assert_eq!(rows.state.item_count(), 99);
    }

    #[test]
    fn a_repeated_key_on_top_goes_to_its_first_row() {
        let mut rows = rows(0..100);
        rows.state.scroll_to(at(40, 3.0));
        rows.sync(with(&[40], 0..99));
        assert_eq!(top(&rows), at(0, 3.0));
    }

    /// A 100 px page: 80 px, then a 50 px list of rows, then 300 px.
    struct Nested {
        rows: Rows<u64>,
        built: Rc<Cell<usize>>,
        page_top: Rc<Cell<f32>>,
        component: bool,
        scrollbar: bool,
        /// A row drawn taller than `ROW`, and its height.
        tall: Rc<Cell<Option<(usize, f32)>>>,
        /// The row with a focusable field, and the field's handle.
        field: Rc<RefCell<Option<(usize, FocusHandle)>>>,
        /// The rows built, in order.
        built_rows: Rc<RefCell<Vec<usize>>>,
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
            let built = self.built.clone();
            let tall = self.tall.clone();
            let field = self.field.clone();
            let built_rows = self.built_rows.clone();
            let list = self
                .rows
                .list(move |ix, _, _| {
                    built.set(built.get() + 1);
                    built_rows.borrow_mut().push(ix);
                    let height = match tall.get() {
                        Some((row, height)) if row == ix => height,
                        _ => ROW,
                    };
                    let handle = field.borrow().clone().filter(|(row, _)| *row == ix);
                    div()
                        .id(ix)
                        .h(px(height))
                        .w_full()
                        .when_some(handle, |row, (_, handle)| row.track_focus(&handle))
                        .into_any_element()
                })
                .flex_none()
                .h(px(50.))
                .w_full()
                .when(self.scrollbar, RowList::scrollbar);
            let page = div()
                .id("outer")
                .flex()
                .flex_col()
                .w(px(200.))
                .h(px(100.))
                .child(top)
                .child(list)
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

    /// One wheel notch at `y`; negative `lines` scroll down, `sideways` swipes across instead.
    fn wheel_at(cx: &mut VisualTestContext, y: f32, lines: f32, sideways: bool) {
        let position = point(px(100.), px(y));
        cx.simulate_mouse_move(position, None, Modifiers::none());
        let delta = if sideways {
            point(lines, 0.)
        } else {
            point(0., lines)
        };
        cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Lines(delta),
            ..Default::default()
        });
        draw(cx);
    }

    fn wheel(cx: &mut VisualTestContext, y: f32, lines: f32) {
        wheel_at(cx, y, lines, false);
    }

    /// The list's offset, its max offset and where the page's top is drawn.
    fn positions(cx: &mut VisualTestContext, view: &Entity<Nested>) -> (f32, f32, f32) {
        cx.update(|_, cx| {
            let view = view.read(cx);
            let state = &view.rows.state;
            (
                state.scroll_px_offset_for_scrollbar().y.as_f32(),
                state.max_offset_for_scrollbar().y.as_f32(),
                view.page_top.get(),
            )
        })
    }

    fn nested(
        cx: &mut TestAppContext,
        count: u64,
        component: bool,
        scrollbar: bool,
    ) -> (Entity<Nested>, &mut VisualTestContext) {
        cx.update(gpui_component::init);
        let (view, window) = cx.add_window_view(|_, _| Nested {
            rows: rows(0..count),
            built: Rc::default(),
            page_top: Rc::default(),
            component,
            scrollbar,
            tall: Rc::default(),
            field: Rc::default(),
            built_rows: Rc::default(),
        });
        draw(window);
        (view, window)
    }

    #[gpui::test]
    fn a_frame_builds_only_the_rows_in_and_near_the_view(cx: &mut TestAppContext) {
        let (view, cx) = nested(cx, MANY, false, true);
        // 50 px of view and the overdraw on each side, in 15 px rows, with one partly shown at
        // each edge.
        let most = ((50.0 + 2.0 * OVERDRAW.as_f32()) / ROW).ceil() as usize + 2;
        let built = cx.update(|_, cx| view.read(cx).built.clone());
        for _ in 0..3 {
            built.set(0);
            cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
            draw(cx);
            assert!(built.get() <= most, "{} rows built", built.get());
            assert!(built.get() >= 4, "the rows in view were not built");
            wheel(cx, 90.0, -1.0);
        }
        cx.update(|_, cx| view.read(cx).rows.reveal(5_000));
        built.set(0);
        draw(cx);
        assert!(built.get() <= most, "{} rows built", built.get());
    }

    #[gpui::test]
    fn the_list_scrolls_to_its_end_then_the_page(cx: &mut TestAppContext) {
        for component in [false, true] {
            let (view, cx) = nested(cx, MANY, component, false);
            wheel(cx, 90.0, -1.0);
            let (offset, _, page) = positions(cx, &view);
            assert!(offset < 0.0, "the list kept still: {offset}");
            assert_eq!(page, 0.0, "the page moved with the list");
            // Near the end of the 10,000 rows, then wheel to the last one.
            cx.update(|_, cx| view.read(cx).rows.reveal(MANY as usize - 3));
            draw(cx);
            loop {
                let (offset, max, page) = positions(cx, &view);
                assert_eq!(page, 0.0, "the page moved before the list's end");
                if offset <= -max + 0.5 {
                    break;
                }
                wheel(cx, 90.0, -1.0);
            }
            let (offset, max, _) = positions(cx, &view);
            assert_eq!(max, MANY as f32 * ROW - 50.0, "component {component}");
            wheel(cx, 90.0, -1.0);
            assert!(
                positions(cx, &view).2 < 0.0,
                "the page stayed put at the list's end"
            );
            assert_eq!(positions(cx, &view).0, offset);
        }
    }

    #[gpui::test]
    fn at_the_list_top_an_upward_wheel_scrolls_the_page(cx: &mut TestAppContext) {
        for component in [false, true] {
            let (view, cx) = nested(cx, MANY, component, true);
            // Over the page's top part: the page moves until the list is under (100, 20).
            while positions(cx, &view).2 > -60.0 {
                wheel(cx, 20.0, -1.0);
            }
            let (offset, _, page) = positions(cx, &view);
            assert_eq!(offset, 0.0);
            wheel(cx, 20.0, 1.0);
            assert!(positions(cx, &view).2 > page, "component {component}");
            assert_eq!(positions(cx, &view).0, 0.0);
        }
    }

    #[gpui::test]
    fn a_short_list_passes_the_first_wheel_on(cx: &mut TestAppContext) {
        // Three 15 px rows fit in 50 px.
        let (view, cx) = nested(cx, 3, false, true);
        assert_eq!(positions(cx, &view).1, 0.0);
        wheel(cx, 90.0, -1.0);
        assert!(positions(cx, &view).2 < 0.0, "the page stayed put");
    }

    #[gpui::test]
    fn an_empty_list_draws_and_passes_the_wheel_on(cx: &mut TestAppContext) {
        let (view, cx) = nested(cx, 0, false, true);
        wheel(cx, 90.0, -1.0);
        assert!(positions(cx, &view).2 < 0.0, "the page stayed put");
    }

    #[gpui::test]
    fn a_sideways_swipe_does_not_scroll_the_list(cx: &mut TestAppContext) {
        let (view, cx) = nested(cx, MANY, false, false);
        wheel_at(cx, 90.0, -1.0, true);
        assert_eq!(positions(cx, &view).0, 0.0);
    }

    #[test]
    fn rows_are_in_view_by_their_heights_and_the_place_of_the_list() {
        // Rows 3 to 5 of ten: from 45 to 85, with 5 more of space below.
        let is_in_view = |top, view| is_in_view(3..=5, &[px(ROW); 10], px(5.0), top, px(view));
        for (top, view, expected) in [
            (at(0, 0.0), 85.0, true),
            (at(0, 0.0), 84.0, false),
            (at(1, 10.0), 60.0, true),
            (at(3, 0.0), 40.0, true),
            (at(3, 1.0), 60.0, false),
            (at(3, 0.0), 39.0, false),
            (at(0, 0.0), 0.0, false),
            // Past the end, so at the end: all ten rows are 150 tall.
            (at(9, 0.0), 120.0, true),
            (at(9, 0.0), 500.0, true),
            (at(9, 0.0), 100.0, false),
        ] {
            assert_eq!(is_in_view(top, view), expected, "{top:?} in {view}");
        }
    }

    #[gpui::test]
    fn show_moves_only_rows_out_of_view_and_puts_the_first_at_the_top(cx: &mut TestAppContext) {
        // The view is 50 tall.
        let (view, cx) = nested(cx, 100, false, true);
        for (from, rows, expected) in [
            (at(10, 0.0), 11..=12, None),
            (at(10, 0.0), 12..=14, Some(at(12, 0.0))),
            (at(10, 0.0), 8..=9, Some(at(8, 0.0))),
            (at(10, 0.0), 11..=30, Some(at(11, 0.0))),
        ] {
            let (has_moved, top) = cx.update(|_, cx| {
                view.update(cx, |view, _| {
                    view.rows.state.scroll_to(from);
                    // A change makes gpui forget what it measured.
                    let mut keys = view.rows.keys().to_vec();
                    keys.push(1000 + keys.len() as u64);
                    view.rows.sync(keys);
                    let heights = vec![px(ROW); view.rows.len()];
                    let first = *rows.start();
                    let has_moved = view.rows.show(rows.clone(), first, &heights, px(0.0));
                    (has_moved, top(&view.rows))
                })
            });
            assert_eq!(has_moved, expected.is_some(), "{rows:?}");
            assert_eq!(top, expected.unwrap_or(from), "{rows:?}");
        }
    }

    #[gpui::test]
    fn reveal_shows_a_row_far_below_and_far_above(cx: &mut TestAppContext) {
        let (view, cx) = nested(cx, MANY, false, true);
        let shown = |cx: &mut VisualTestContext, ix: usize| {
            cx.update(|_, cx| {
                let state = &view.read(cx).rows.state;
                (
                    state.item_is_above_viewport(ix),
                    state.item_is_below_viewport(ix),
                    state.bounds_for_item(ix),
                    state.viewport_bounds(),
                )
            })
        };
        cx.update(|_, cx| view.read(cx).rows.reveal(9_000));
        draw(cx);
        let (above, below, row, viewport) = shown(cx, 9_000);
        assert_eq!((above, below), (Some(false), Some(false)));
        let row = row.expect("row 9000 built");
        assert!(row.top() >= viewport.top() && row.bottom() <= viewport.bottom());
        // The row shows at the bottom edge: scrolled just enough.
        assert_eq!(row.bottom(), viewport.bottom());

        cx.update(|_, cx| view.read(cx).rows.reveal(10));
        draw(cx);
        assert_eq!(cx.update(|_, cx| top(&view.read(cx).rows)), at(10, 0.0));
        let (above, below, _, _) = shown(cx, 10);
        assert_eq!((above, below), (Some(false), Some(false)));

        cx.update(|_, cx| view.read(cx).rows.to_top());
        draw(cx);
        assert_eq!(positions(cx, &view).0, 0.0);
    }

    #[gpui::test]
    fn a_list_following_its_tail_stays_at_the_end_until_scrolled_away(cx: &mut TestAppContext) {
        let (view, cx) = nested(cx, 0, false, true);
        let sync = |cx: &mut VisualTestContext, range| {
            cx.update(|_, cx| view.update(cx, |view, _| view.rows.sync(keys(range))));
            draw(cx);
        };
        let at_end = |cx: &mut VisualTestContext| {
            let (offset, max, _) = positions(cx, &view);
            max > 0.0 && offset == -max
        };
        cx.update(|_, cx| view.read(cx).rows.follow_tail());
        // Rows that fit, then rows that overflow at once: the view goes to the end.
        sync(cx, 0..2);
        sync(cx, 0..40);
        assert!(at_end(cx));
        sync(cx, 0..60);
        assert!(at_end(cx));
        // A capped log: the oldest rows drop as new ones come.
        sync(cx, 20..80);
        assert!(at_end(cx));

        wheel(cx, 90.0, 1.0);
        let (offset, ..) = positions(cx, &view);
        assert!(!at_end(cx));
        sync(cx, 20..90);
        assert_eq!(
            positions(cx, &view).0,
            offset,
            "the view moved while scrolled away"
        );
        sync(cx, 30..100);
        // Ten rows dropped above the view: it stays on the same rows, ten rows nearer the top.
        assert_eq!(positions(cx, &view).0, offset + 10.0 * ROW);

        while !at_end(cx) {
            wheel(cx, 90.0, -1.0);
        }
        sync(cx, 30..120);
        assert!(at_end(cx), "following did not resume at the end");
        cx.update(|_, cx| view.update(cx, |view, _| view.rows.sync((30..120).rev().collect())));
        draw(cx);
        assert!(at_end(cx), "a reorder stopped the following");
    }

    #[gpui::test]
    fn the_scrollbar_spans_the_whole_list_from_the_first_frame(cx: &mut TestAppContext) {
        let (view, cx) = nested(cx, MANY, false, true);
        assert_eq!(positions(cx, &view).1, MANY as f32 * ROW - 50.0);
    }

    #[gpui::test]
    fn a_tall_row_keeps_its_measured_height_until_it_is_built_again(cx: &mut TestAppContext) {
        const COUNT: u64 = 40;
        let (view, cx) = nested(cx, COUNT, false, true);
        let max = |cx: &mut VisualTestContext| positions(cx, &view).1;
        let tall = cx.update(|_, cx| view.read(cx).tall.clone());
        tall.set(Some((1, 100.0)));
        cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
        draw(cx);
        let measured = (COUNT - 1) as f32 * ROW + 100.0 - 50.0;
        assert_eq!(max(cx), measured);

        // A row added at the end comes with the hint; the tall row keeps its height.
        cx.update(|_, cx| view.update(cx, |view, _| view.rows.sync(keys(0..COUNT + 1))));
        assert_eq!(max(cx), measured + ROW);
        cx.update(|_, cx| {
            view.read(cx)
                .rows
                .state
                .clone()
                .with_uniform_item_height(px(ROW))
        });
        assert_eq!(max(cx), measured + ROW, "hinting again");
        draw(cx);
        assert_eq!(max(cx), measured + ROW);

        // Out of view and overdraw, a remeasured row keeps its last height until it is built.
        cx.update(|_, cx| view.read(cx).rows.reveal(COUNT as usize));
        draw(cx);
        tall.set(Some((1, 40.0)));
        cx.update(|_, cx| view.read(cx).rows.remeasure(1));
        draw(cx);
        assert_eq!(max(cx), measured + ROW);
        cx.update(|_, cx| view.read(cx).rows.to_top());
        draw(cx);
        assert_eq!(max(cx), measured + ROW - 60.0);
        // Out of range: nothing to measure.
        cx.update(|_, cx| view.read(cx).rows.remeasure(COUNT as usize + 1));
    }

    #[gpui::test]
    fn a_focused_row_follows_its_key_and_keeps_the_view(cx: &mut TestAppContext) {
        let handle = cx.update(|cx| cx.focus_handle());
        let mark = |rows: &Rows<u64>| rows.focused.as_ref().map(|(ix, _)| *ix);
        let mut rows = rows(0..100);
        rows.state.scroll_to(at(40, 3.0));
        rows.keep_focused(Some((40, handle.clone())));
        assert_eq!(top(&rows), at(40, 3.0), "marking moved the view");
        assert_eq!(mark(&rows), Some(40));
        // Rows added above, removed above, one added at the head as one drops at the tail.
        rows.sync(with(&[500, 501, 502], 0..100));
        assert_eq!(mark(&rows), Some(43));
        rows.sync(keys(0..100));
        assert_eq!(mark(&rows), Some(40));
        rows.sync(with(&[1000], 0..99));
        assert_eq!(mark(&rows), Some(41));
        assert_eq!(top(&rows), at(41, 3.0));
        // Rows changed below it leave it alone; its own row gone, the mark goes.
        rows.sync(with(&[1000], 0..50));
        assert_eq!(mark(&rows), Some(41));
        rows.sync(with(&[1000], (0..50).filter(|&k| k != 40)));
        assert_eq!(mark(&rows), None);
        // Out of range, or cleared: no mark, and the view stays.
        rows.keep_focused(Some((500, handle.clone())));
        assert_eq!(mark(&rows), None);
        rows.keep_focused(Some((20, handle)));
        rows.state.scroll_to(at(20, 2.0));
        rows.keep_focused(None);
        assert_eq!(mark(&rows), None);
        assert_eq!(top(&rows), at(20, 2.0), "unmarking moved the view");
    }

    #[gpui::test]
    fn a_focused_row_is_built_far_out_of_view_until_let_go(cx: &mut TestAppContext) {
        let (view, cx) = nested(cx, MANY, false, true);
        let handle = cx.update(|_, cx| cx.focus_handle());
        let (field, built_rows) = cx.update(|_, cx| {
            let view = view.read(cx);
            (view.field.clone(), view.built_rows.clone())
        });
        let frame = |cx: &mut VisualTestContext| {
            built_rows.borrow_mut().clear();
            cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
            draw(cx);
            built_rows.borrow().clone()
        };
        *field.borrow_mut() = Some((1, handle.clone()));
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.rows.keep_focused(Some((1, handle.clone())))
            })
        });
        draw(cx);
        cx.update(|window, cx| window.focus(&handle, cx));
        cx.update(|_, cx| view.read(cx).rows.reveal(5_000));
        assert!(frame(cx).contains(&1), "the focused row was not built");

        // Rows added above: the row and its mark move to 4.
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.rows.sync(with(&[100_000, 100_001, 100_002], 0..MANY))
            })
        });
        *field.borrow_mut() = Some((4, handle.clone()));
        let built = frame(cx);
        assert!(built.contains(&4), "the moved focused row was not built");
        assert!(!built.contains(&1));
        assert!(cx.update(|window, _| handle.is_focused(window)));

        cx.update(|_, cx| view.update(cx, |view, _| view.rows.keep_focused(None)));
        assert!(!frame(cx).contains(&4), "a row let go was still built");
    }
}
