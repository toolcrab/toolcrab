//! A failure line that appears in a scroll area is brought into view, once.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, Context, Entity, ListAlignment, ListState, Modifiers, ScrollDelta, ScrollEvent,
    ScrollHandle, TestAppContext, VisualTestContext, list, point,
};
use gpui_component::setting::{SettingGroup, SettingItem, SettingPage, Settings};

use super::*;
use crate::scroll::ChainScroll;

const LINE: &str = "failure";
const SECOND: &str = "second-failure";
const AREA: &str = "area";
const INNER: &str = "inner";
const WIDTH: f32 = 200.0;
const HEIGHT: f32 = 100.0;
const SHORT: &str = "The disk is full.";
const OTHER: &str = "The file is gone.";

/// The areas around the line.
#[derive(Clone, Copy, PartialEq)]
enum Around {
    Chained,
    Revealing,
    WithScrollbar,
    /// A chained area of 60 pt with 200 pt over the line, inside a chained one.
    Nested,
    /// The same inner area in the first row of a list, 70 pt under its top.
    InList,
    /// The same inner area in a group of a settings page 300 pt high.
    InSettings,
    /// The line itself in the first row of a list or in a group of that settings page.
    RowOfList,
    RowOfSettings,
    Nothing,
}

struct Page {
    around: Around,
    /// The page that the area shows, a part of its id.
    tab: usize,
    above: f32,
    text: Option<&'static str>,
    /// Under the first line, this far from it.
    second: Option<(f32, &'static str)>,
    below: f32,
    area: ScrollHandle,
    inner: ScrollHandle,
    list: ListState,
    draws: Rc<Cell<usize>>,
}

pub(super) fn space(height: f32) -> AnyElement {
    div().flex_none().h(px(height)).into_any_element()
}

impl Page {
    fn new(around: Around, above: f32, text: Option<&'static str>, below: f32) -> Self {
        Self {
            around,
            tab: 0,
            above,
            text,
            second: None,
            below,
            area: ScrollHandle::new(),
            inner: ScrollHandle::new(),
            list: ListState::new(2, ListAlignment::Top, px(1_000.)),
            draws: Rc::default(),
        }
    }

    fn content(&self, cx: &App) -> Vec<AnyElement> {
        let line = |id, text| failure_line(id, Tone::Error, text, cx).into_any_element();
        let mut content = vec![space(self.above)];
        content.extend(self.text.map(|text| line(LINE, text)));
        if let Some((gap, text)) = self.second {
            content.extend([space(gap), line(SECOND, text)]);
        }
        content.push(space(self.below));
        content
    }

    /// A row of a list: the inner area `above` under its top, or the content itself.
    fn row(&self, above: f32, cx: &App) -> AnyElement {
        let row = div().flex().flex_col().w_full();
        match self.around {
            Around::RowOfList | Around::RowOfSettings => row.children(self.content(cx)),
            _ => row.child(space(above)).child(self.inner(cx)),
        }
        .into_any_element()
    }

    fn inner(&self, cx: &App) -> AnyElement {
        div()
            .id(INNER)
            .debug_selector(|| INNER.into())
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .h(px(60.))
            .overflow_y_chained()
            .track_scroll(&self.inner)
            .children(self.content(cx))
            .into_any_element()
    }
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.draws.set(self.draws.get() + 1);
        let area = div()
            .id((AREA, self.tab))
            .debug_selector(|| AREA.into())
            .flex()
            .flex_col()
            .w(px(WIDTH))
            .h(px(HEIGHT));
        match self.around {
            Around::Chained => area
                .overflow_y_chained()
                .track_scroll(&self.area)
                .children(self.content(cx))
                .into_any_element(),
            Around::WithScrollbar => area
                .overflow_y_chained()
                .track_scroll(&self.area)
                .scrollbar()
                .children(self.content(cx))
                .into_any_element(),
            Around::Revealing => area
                .overflow_y_revealing()
                .track_scroll(&self.area)
                .children(self.content(cx))
                .into_any_element(),
            Around::Nested => area
                .overflow_y_chained()
                .track_scroll(&self.area)
                .child(space(150.))
                .child(self.inner(cx))
                .child(space(300.))
                .into_any_element(),
            Around::InList | Around::RowOfList => {
                let page = cx.entity();
                let rows = list(self.list.clone(), move |row, _, cx| match row {
                    0 => page.read(cx).row(70., cx),
                    _ => space(400.),
                });
                area.child(rows.size_full()).into_any_element()
            }
            Around::InSettings | Around::RowOfSettings => {
                let page = cx.entity();
                let item = SettingItem::render(move |_, _, cx| page.read(cx).row(200., cx));
                let last = SettingItem::render(|_, _, _| space(900.));
                div()
                    .w(px(700.))
                    .h(px(300.))
                    .child(
                        Settings::new("settings").page(
                            SettingPage::new("Page")
                                .group(SettingGroup::new().item(item))
                                .group(SettingGroup::new().item(last)),
                        ),
                    )
                    .into_any_element()
            }
            Around::Nothing => div()
                .flex()
                .flex_col()
                .w(px(WIDTH))
                .children(self.content(cx))
                .into_any_element(),
        }
    }
}

/// `page` in a window. Without motion the scrollbars ask for no frame of their own, so the frames
/// that [`settle`] counts are those the areas ask for.
pub(super) fn open<V: Render>(
    page: V,
    cx: &mut TestAppContext,
) -> (Entity<V>, &mut VisualTestContext) {
    cx.update(gpui_component::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let (page, cx) = cx.add_window_view(|_, _| page);
    cx.simulate_resize(gpui::size(px(700.), px(300.)));
    settle(cx);
    (page, cx)
}

/// Delivers next frames until none is asked for; how many it took.
pub(super) fn settle(cx: &mut VisualTestContext) -> usize {
    cx.run_until_parked();
    for frames in 0..10 {
        if cx.update(|window, cx| window.simulate_next_frame(cx)) == 0 {
            return frames;
        }
        cx.run_until_parked();
    }
    panic!("the window never settles");
}

pub(super) fn change<V: Render>(
    page: &Entity<V>,
    cx: &mut VisualTestContext,
    change: impl FnOnce(&mut V),
) {
    page.update(cx, |page, cx| {
        change(page);
        cx.notify();
    });
    cx.run_until_parked();
}

pub(super) fn redraw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    settle(cx);
}

fn offset(page: &Entity<Page>, cx: &mut VisualTestContext) -> f32 {
    page.read_with(cx, |page, _| page.area.offset().y.as_f32())
}

fn scroll_to(page: &Entity<Page>, cx: &mut VisualTestContext, y: f32) {
    change(page, cx, |page| page.area.set_offset(point(px(0.), px(y))));
}

fn drawn(id: &'static str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    cx.debug_bounds(id).expect(id)
}

/// The top and the bottom of `id` as drawn in the window.
pub(super) fn span(id: &'static str, cx: &mut VisualTestContext) -> (f32, f32) {
    let bounds = drawn(id, cx);
    (bounds.top().as_f32(), bounds.bottom().as_f32())
}

fn is_within(id: &'static str, area: &'static str, cx: &mut VisualTestContext) -> bool {
    let (line, area) = (drawn(id, cx), drawn(area, cx));
    line.top() >= area.top() && line.bottom() <= area.bottom()
}

#[gpui::test]
fn a_line_that_appears_under_the_visible_part_comes_into_view_in_one_frame(
    cx: &mut TestAppContext,
) {
    for around in [Around::Chained, Around::Revealing, Around::WithScrollbar] {
        let (page, cx) = open(Page::new(around, 250.0, None, 80.0), cx);
        assert_eq!(offset(&page, cx), 0.0);
        let draws = page.read_with(cx, |page, _| page.draws.clone());
        let before = draws.get();
        change(&page, cx, |page| page.text = Some(SHORT));
        assert_eq!(draws.get(), before + 1);
        assert!(!is_within(LINE, AREA, cx), "one frame late");
        assert_eq!(settle(cx), 1);
        assert_eq!(draws.get(), before + 2, "nothing goes on drawing");
        assert_eq!(span(LINE, cx), (84.0, 100.0), "no further than needed");
        assert_eq!(offset(&page, cx), -166.0);
    }
}

#[gpui::test]
fn a_line_that_appears_above_the_visible_part_comes_into_view(cx: &mut TestAppContext) {
    let (page, cx) = open(Page::new(Around::Chained, 50.0, None, 500.0), cx);
    scroll_to(&page, cx, -300.0);
    change(&page, cx, |page| page.text = Some(SHORT));
    assert_eq!(settle(cx), 1);
    assert_eq!(span(LINE, cx), (0.0, 16.0));
}

#[gpui::test]
fn a_line_partly_in_view_is_shown_whole(cx: &mut TestAppContext) {
    for (scrolled, shown) in [(-160.0, -166.0), (-255.0, -250.0)] {
        let (page, cx) = open(Page::new(Around::Chained, 250.0, None, 500.0), cx);
        scroll_to(&page, cx, scrolled);
        change(&page, cx, |page| page.text = Some(SHORT));
        settle(cx);
        assert_eq!(offset(&page, cx), shown, "from {scrolled}");
    }
}

#[gpui::test]
fn a_line_that_appears_in_view_moves_nothing(cx: &mut TestAppContext) {
    for scrolled in [-166.0, -200.0, -250.0] {
        let (page, cx) = open(Page::new(Around::Chained, 250.0, None, 500.0), cx);
        scroll_to(&page, cx, scrolled);
        change(&page, cx, |page| page.text = Some(SHORT));
        assert_eq!(settle(cx), 0, "no frame is asked for");
        assert_eq!(offset(&page, cx), scrolled);
    }
}

#[gpui::test]
fn the_person_scrolls_away_until_the_text_changes_or_the_line_comes_back(cx: &mut TestAppContext) {
    for around in [Around::Chained, Around::Revealing] {
        let (page, cx) = open(Page::new(around, 250.0, None, 500.0), cx);
        change(&page, cx, |page| page.text = Some(SHORT));
        settle(cx);
        let position = point(px(50.), px(50.));
        cx.simulate_mouse_move(position, None, Modifiers::none());
        cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.), px(120.))),
            ..Default::default()
        });
        for _ in 0..3 {
            redraw(cx);
            assert_eq!(offset(&page, cx), -46.0);
        }
        change(&page, cx, |page| page.text = Some(OTHER));
        settle(cx);
        assert_eq!(offset(&page, cx), -166.0, "a new text");
        change(&page, cx, |page| page.text = None);
        scroll_to(&page, cx, 0.0);
        change(&page, cx, |page| page.text = Some(OTHER));
        settle(cx);
        assert_eq!(offset(&page, cx), -166.0, "the same text, shown anew");
    }
}

#[gpui::test]
fn a_line_higher_than_the_area_shows_its_top(cx: &mut TestAppContext) {
    let long: &'static str = Box::leak("a long reason ".repeat(60).into_boxed_str());
    for scrolled in [0.0, -300.0, -600.0] {
        let (page, cx) = open(Page::new(Around::Chained, 250.0, None, 900.0), cx);
        scroll_to(&page, cx, scrolled);
        change(&page, cx, |page| page.text = Some(long));
        settle(cx);
        assert!(drawn(LINE, cx).size.height > px(HEIGHT));
        assert_eq!(offset(&page, cx), -250.0, "from {scrolled}");
    }
}

#[gpui::test]
fn a_line_without_a_scroll_area_or_in_one_that_fits_moves_nothing(cx: &mut TestAppContext) {
    for around in [Around::Nothing, Around::Chained] {
        let (page, cx) = open(Page::new(around, 20.0, None, 20.0), cx);
        change(&page, cx, |page| page.text = Some(SHORT));
        assert_eq!(settle(cx), 0);
        assert_eq!(span(LINE, cx), (20.0, 36.0));
    }
}

/// How far the area, the inner area and the list are scrolled.
fn offsets(page: &Entity<Page>, cx: &mut VisualTestContext) -> [f32; 3] {
    page.read_with(cx, |page, _| {
        let list = page.list.scroll_px_offset_for_scrollbar();
        [page.area.offset(), page.inner.offset(), list].map(|at| at.y.as_f32())
    })
}

#[gpui::test]
fn what_opens_with_a_standing_line_opens_at_its_top(cx: &mut TestAppContext) {
    for around in [
        Around::Chained,
        Around::Revealing,
        Around::WithScrollbar,
        Around::Nested,
        Around::InList,
    ] {
        let (page, cx) = open(Page::new(around, 200.0, Some(SHORT), 40.0), cx);
        redraw(cx);
        assert_eq!(offsets(&page, cx), [0.0; 3]);
        if matches!(around, Around::Chained | Around::Nested) {
            change(&page, cx, |page| page.text = Some(OTHER));
            settle(cx);
            assert_eq!(span(LINE, cx), (84.0, 100.0), "a new text still shows");
        }
    }
}

#[gpui::test]
fn a_settings_page_opens_at_its_top_over_a_standing_line(cx: &mut TestAppContext) {
    for around in [Around::InSettings, Around::RowOfSettings] {
        let (page, cx) = open(Page::new(around, 240.0, Some(SHORT), 40.0), cx);
        redraw(cx);
        assert_eq!(offsets(&page, cx)[1], 0.0);
        let line = span(LINE, cx);
        assert!(line.0 > 300.0, "still under the visible part: {line:?}");
    }
}

#[gpui::test]
fn a_page_switched_to_in_the_same_place_opens_at_its_top(cx: &mut TestAppContext) {
    let (page, cx) = open(Page::new(Around::Revealing, 250.0, None, 80.0), cx);
    change(&page, cx, |page| {
        page.tab = 1;
        page.text = Some(SHORT);
    });
    settle(cx);
    assert_eq!(offset(&page, cx), 0.0);
}

#[gpui::test]
fn a_line_that_a_list_draws_again_while_the_person_scrolls_moves_nothing(cx: &mut TestAppContext) {
    for around in [Around::InList, Around::RowOfList] {
        let (page, cx) = open(Page::new(around, 200.0, None, 40.0), cx);
        change(&page, cx, |page| page.text = Some(SHORT));
        settle(cx);
        change(&page, cx, |page| {
            page.inner.set_offset(point(px(0.), px(0.)))
        });
        for y in [-400.0, -120.0, -100.0, -60.0, 0.0, -400.0, -10.0] {
            change(&page, cx, |page| {
                let to = point(px(0.), px(y));
                page.list.set_offset_from_scrollbar(to);
            });
            settle(cx);
            assert_eq!(cx.debug_bounds(LINE).is_none(), y == -400.0, "{y}");
            assert_eq!(offsets(&page, cx), [0.0, 0.0, y]);
        }
    }
}

#[gpui::test]
fn of_two_new_lines_the_first_one_is_shown(cx: &mut TestAppContext) {
    let (page, cx) = open(Page::new(Around::Chained, 250.0, None, 500.0), cx);
    change(&page, cx, |page| {
        page.text = Some(SHORT);
        page.second = Some((200.0, OTHER));
    });
    settle(cx);
    assert_eq!(offset(&page, cx), -166.0);
    change(&page, cx, |page| page.second = Some((200.0, SHORT)));
    settle(cx);
    assert_eq!(offset(&page, cx), -382.0, "only the second one is new");
}

#[gpui::test]
fn nested_areas_show_the_line_together_in_one_frame(cx: &mut TestAppContext) {
    let (page, cx) = open(Page::new(Around::Nested, 200.0, None, 40.0), cx);
    change(&page, cx, |page| page.text = Some(SHORT));
    assert_eq!(settle(cx), 1);
    let inner = page.read_with(cx, |page, _| page.inner.offset().y.as_f32());
    assert_eq!(inner, -156.0);
    assert_eq!(span(INNER, cx), (40.0, 100.0));
    assert_eq!(span(LINE, cx), (84.0, 100.0));
}

#[gpui::test]
fn a_list_around_an_area_ends_where_the_line_is_seen(cx: &mut TestAppContext) {
    let (page, cx) = open(Page::new(Around::InList, 200.0, None, 40.0), cx);
    assert_eq!(span(INNER, cx), (70.0, 130.0));
    change(&page, cx, |page| page.text = Some(SHORT));
    assert!(settle(cx) <= 1);
    assert_eq!(span(INNER, cx), (40.0, 100.0));
    assert_eq!(span(LINE, cx), (84.0, 100.0));
    redraw(cx);
    assert_eq!(span(LINE, cx), (84.0, 100.0));
}

#[gpui::test]
fn on_a_settings_page_the_line_ends_in_the_window_and_in_its_area(cx: &mut TestAppContext) {
    let (page, cx) = open(Page::new(Around::InSettings, 200.0, None, 40.0), cx);
    let inner = span(INNER, cx);
    assert!(inner.0 < 300.0 && inner.1 > 300.0, "half seen: {inner:?}");
    change(&page, cx, |page| page.text = Some(SHORT));
    settle(cx);
    assert!(is_within(LINE, INNER, cx));
    assert_eq!(span(LINE, cx), (284.0, 300.0));
}
