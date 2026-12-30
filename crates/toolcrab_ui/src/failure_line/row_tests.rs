//! A failure line that appears directly in a row of a list is brought into view, once.

use std::rc::Rc;

use gpui::{
    AnyElement, Axis, Context, Entity, FocusHandle, Modifiers, ScrollDelta, ScrollEvent,
    ScrollHandle, TestAppContext, VisualTestContext, point,
};
use gpui_component::setting::Settings;
use toolcrab_platform::Capabilities;

use super::scroll_tests::{change, open, redraw, settle, space, span};
use super::*;
use crate::Lucide;
use crate::rows::Rows;
use crate::scroll::ChainScroll;
use crate::settings_page::{Control, Group, PageSpec, Row, Text};

const LINE: &str = "failure";
const SECOND: &str = "second-failure";
const SHORT: &str = "The disk is full.";
const OTHER: &str = "The file is gone.";
/// The height of a row without a line.
const ROW: f32 = 40.0;
/// The height of the list, and of the area around it.
const HEIGHT: f32 = 100.0;

#[derive(Clone, Copy, PartialEq)]
enum Around {
    Nothing,
    /// The list 60 pt under the top of an area as high as the list, 300 pt over its end.
    Chained,
    Revealing,
    /// The rows are those of a declared settings page 300 pt high, the first two in one group.
    Settings,
    /// The list is in the third row of that page.
    ListInSettings,
}

struct Failure {
    row: u64,
    id: &'static str,
    text: &'static str,
}

struct Page {
    around: Around,
    rows: Rows<u64>,
    failures: Vec<Failure>,
    /// This row asks once, when it is drawn, to be shown whole.
    reveals: Option<u64>,
    area: ScrollHandle,
    focus: FocusHandle,
}

fn failure(row: u64, id: &'static str, text: &'static str) -> Failure {
    Failure { row, id, text }
}

fn row_id(key: u64) -> &'static str {
    Box::leak(format!("row-{key}").into_boxed_str())
}

impl Page {
    fn row(&self, key: u64, height: f32, cx: &App) -> AnyElement {
        let failures = self.failures.iter().filter(|failure| failure.row == key);
        div()
            .id(row_id(key))
            .debug_selector(|| row_id(key).into())
            .flex()
            .flex_col()
            .w_full()
            .child(space(height))
            .children(failures.map(|line| failure_line(line.id, Tone::Error, line.text, cx)))
            .into_any_element()
    }

    fn list(&self, cx: &Context<Self>) -> AnyElement {
        let draw = |page: &mut Self, ix, _: &mut Window, cx: &mut Context<Self>| {
            let key = page.rows.keys()[ix];
            let row = page.row(key, ROW, cx);
            if page.reveals != Some(key) {
                return row;
            }
            let entity = cx.entity();
            let reveal = move |_, window: &mut Window, cx: &mut App| {
                window.defer(cx, move |_, cx| {
                    entity.update(cx, |page, cx| {
                        if page.reveals.take().is_some() {
                            page.rows.reveal(ix);
                            cx.notify();
                        }
                    });
                });
            };
            let reveal = canvas(reveal, |_, _, _, _| {}).absolute().inset_0();
            div().relative().child(row).child(reveal).into_any_element()
        };
        let list = self.rows.list(cx.processor(draw));
        let list = list.w_full().h(px(HEIGHT)).flex_none();
        list.into_any_element()
    }

    fn settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let (page, with_list) = (cx.entity(), self.around == Around::ListInSettings);
        let row = move |key: u64| {
            let page = page.clone();
            let draw = move |_: &_, _: &mut Window, cx: &mut App| {
                page.update(cx, |page, cx| match key {
                    2 if with_list => page.list(cx),
                    _ => page.row(key, HEIGHT, cx),
                })
            };
            Row::new(
                Text::Plain(format!("Row {key}")),
                Control::custom("test", draw),
            )
            .vertical()
        };
        let spec = PageSpec {
            id: "test",
            label_key: "settings.agents.switches",
            icon: Lucide::Check,
            rank: 0,
            groups: Rc::new(move |_, _| {
                let first = Group::new().row(row(0)).row(row(1));
                let rest = (2..9).map(|key| Group::new().row(row(key)));
                [first].into_iter().chain(rest).collect()
            }),
        };
        let page = spec.render(Axis::Vertical, &Default::default(), &Capabilities::ALL);
        div()
            .w(px(700.))
            .h(px(300.))
            .child(Settings::new("settings").page(page))
            .into_any_element()
    }
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let area = div().id("area").flex().flex_col().w(px(200.));
        let area = match self.around {
            Around::Nothing => return area.child(self.list(cx)).into_any_element(),
            Around::Settings | Around::ListInSettings => return self.settings(cx),
            Around::Chained => area.h(px(HEIGHT)).overflow_y_chained(),
            Around::Revealing => area.h(px(HEIGHT)).overflow_y_revealing(),
        };
        area.track_scroll(&self.area)
            .child(space(60.))
            .child(self.list(cx))
            .child(space(300.))
            .into_any_element()
    }
}

/// A page of rows 0 to 19 with these failures.
fn show(
    around: Around,
    failures: Vec<Failure>,
    cx: &mut TestAppContext,
) -> (Entity<Page>, &mut VisualTestContext) {
    let mut rows = Rows::new(px(ROW));
    rows.sync((0..20).collect());
    let page = Page {
        around,
        rows,
        failures,
        reveals: None,
        area: ScrollHandle::new(),
        focus: cx.update(|cx| cx.focus_handle()),
    };
    open(page, cx)
}

fn wheel(delta: f32, cx: &mut VisualTestContext) {
    let position = point(px(50.), px(50.));
    cx.simulate_mouse_move(position, None, Modifiers::none());
    cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(delta))),
        ..Default::default()
    });
    settle(cx);
}

fn top(id: &'static str, cx: &mut VisualTestContext) -> f32 {
    span(id, cx).0
}

fn area_offset(page: &Entity<Page>, cx: &mut VisualTestContext) -> f32 {
    page.read_with(cx, |page, _| page.area.offset().y.as_f32())
}

#[gpui::test]
fn a_line_that_appears_in_a_row_under_the_edge_comes_into_view_and_the_list_settles(
    cx: &mut TestAppContext,
) {
    let (page, cx) = show(Around::Nothing, vec![], cx);
    assert_eq!(span(row_id(2), cx), (80.0, 120.0));
    change(&page, cx, |page| {
        page.failures = vec![failure(2, LINE, SHORT)]
    });
    assert!(settle(cx) <= 1);
    assert_eq!(span(LINE, cx), (84.0, 100.0), "no further than needed");
    redraw(cx);
    assert_eq!(settle(cx), 0, "no frame is asked for after that");
    assert_eq!(span(LINE, cx), (84.0, 100.0));
}

#[gpui::test]
fn a_line_that_appears_over_the_upper_edge_comes_into_view(cx: &mut TestAppContext) {
    let (page, cx) = show(Around::Nothing, vec![failure(5, LINE, SHORT)], cx);
    wheel(-250.0, cx);
    assert_eq!(span(LINE, cx), (-10.0, 6.0));
    change(&page, cx, |page| page.failures[0].text = OTHER);
    settle(cx);
    assert_eq!(span(LINE, cx), (0.0, 16.0));
}

#[gpui::test]
fn a_list_opens_at_its_top_over_a_standing_line(cx: &mut TestAppContext) {
    for row in [1, 2, 10] {
        for around in [Around::Nothing, Around::Chained, Around::Revealing] {
            let (page, cx) = show(around, vec![failure(row, LINE, SHORT)], cx);
            redraw(cx);
            assert_eq!(area_offset(&page, cx), 0.0);
            let start = if around == Around::Nothing { 0.0 } else { 60.0 };
            assert_eq!(top(row_id(0), cx), start, "line in row {row}");
        }
    }
}

#[gpui::test]
fn a_row_with_a_standing_line_that_comes_back_moves_nothing(cx: &mut TestAppContext) {
    let (page, cx) = show(Around::Nothing, vec![], cx);
    change(&page, cx, |page| {
        page.failures = vec![failure(2, LINE, SHORT)]
    });
    settle(cx);
    wheel(36.0, cx);
    assert_eq!(top(row_id(0), cx), 0.0);
    wheel(-300.0, cx);
    assert!(cx.debug_bounds(LINE).is_none());
    assert_eq!(top(row_id(7), cx), -4.0);
    for (delta, line) in [(166.0, -14.0), (4.0, -10.0), (30.0, 20.0), (90.0, 110.0)] {
        wheel(delta, cx);
        assert_eq!(top(LINE, cx), line, "after {delta}");
    }
    wheel(-300.0, cx);
    wheel(300.0, cx);
    assert_eq!(top(row_id(0), cx), -10.0);
}

#[gpui::test]
fn an_area_around_the_list_moves_for_a_new_line_and_not_for_a_row_that_comes_back(
    cx: &mut TestAppContext,
) {
    for around in [Around::Chained, Around::Revealing] {
        let (page, cx) = show(around, vec![], cx);
        change(&page, cx, |page| {
            page.failures = vec![failure(0, LINE, SHORT)]
        });
        settle(cx);
        assert_eq!(area_offset(&page, cx), -16.0, "the list itself stays");
        assert_eq!(span(LINE, cx), (84.0, 100.0));

        change(&page, cx, |page| {
            page.failures = vec![failure(2, LINE, SHORT)]
        });
        assert_eq!(settle(cx), 1);
        assert_eq!(area_offset(&page, cx), -60.0);
        assert_eq!(span(LINE, cx), (84.0, 100.0));

        wheel(-300.0, cx);
        assert!(cx.debug_bounds(LINE).is_none());
        change(&page, cx, |page| {
            page.area.set_offset(point(px(0.), px(-20.)))
        });
        for _ in 0..5 {
            wheel(60.0, cx);
            assert_eq!(area_offset(&page, cx), -20.0);
        }
        assert!(cx.debug_bounds(LINE).is_some());
    }
}

#[gpui::test]
fn a_new_text_in_a_standing_line_shows_it_again(cx: &mut TestAppContext) {
    let (page, cx) = show(Around::Nothing, vec![failure(2, LINE, SHORT)], cx);
    change(&page, cx, |page| page.failures[0].text = OTHER);
    settle(cx);
    assert_eq!(span(LINE, cx), (84.0, 100.0));
}

#[gpui::test]
fn of_new_lines_in_several_rows_the_first_one_is_shown(cx: &mut TestAppContext) {
    let (page, cx) = show(Around::Nothing, vec![], cx);
    change(&page, cx, |page| {
        page.failures = vec![failure(0, LINE, SHORT), failure(2, SECOND, SHORT)];
    });
    assert_eq!(settle(cx), 0);
    assert_eq!(top(row_id(0), cx), 0.0, "the first one is in view");
    change(&page, cx, |page| page.failures[1].text = OTHER);
    settle(cx);
    assert_eq!(span(SECOND, cx), (84.0, 100.0), "only this one is new");
}

#[gpui::test]
fn a_line_that_appears_in_view_moves_nothing(cx: &mut TestAppContext) {
    let (page, cx) = show(Around::Nothing, vec![], cx);
    wheel(-30.0, cx);
    change(&page, cx, |page| {
        page.failures = vec![failure(1, LINE, SHORT)]
    });
    assert_eq!(settle(cx), 0);
    assert_eq!(span(LINE, cx), (50.0, 66.0));
}

#[gpui::test]
fn a_line_higher_than_the_list_shows_its_top(cx: &mut TestAppContext) {
    let long: &'static str = Box::leak("a long reason ".repeat(60).into_boxed_str());
    for around in [Around::Nothing, Around::Revealing] {
        for scrolled in [0.0, -30.0, -75.0] {
            let (page, cx) = show(around, vec![], cx);
            change(&page, cx, |page| {
                page.area.set_offset(point(px(0.), px(-60.)))
            });
            wheel(scrolled, cx);
            change(&page, cx, |page| {
                page.failures = vec![failure(1, LINE, long)]
            });
            settle(cx);
            let (line, end) = span(LINE, cx);
            assert_eq!(line, 0.0, "from {scrolled}");
            assert!(end > HEIGHT);
        }
    }
}

#[gpui::test]
fn a_row_that_reveals_itself_ends_where_it_would_without_the_line(cx: &mut TestAppContext) {
    let long: &'static str = Box::leak("a long reason ".repeat(60).into_boxed_str());
    for text in [SHORT, long] {
        let (page, cx) = show(Around::Nothing, vec![], cx);
        change(&page, cx, |page| {
            page.failures = vec![failure(1, LINE, text)];
            page.reveals = Some(1);
        });
        settle(cx);
        let end = span(row_id(1), cx).1;
        assert_eq!(end, if text == SHORT { 96.0 } else { HEIGHT });
    }
}

#[gpui::test]
fn a_row_is_known_by_its_key_when_its_place_in_the_list_changes(cx: &mut TestAppContext) {
    let (page, cx) = show(Around::Nothing, vec![failure(3, LINE, SHORT)], cx);
    assert!(cx.debug_bounds(LINE).is_none());
    change(&page, cx, |page| {
        page.rows.sync((0..20).filter(|&key| key != 1).collect());
    });
    settle(cx);
    assert_eq!(top(row_id(0), cx), 0.0, "a standing line moved up");
    assert_eq!(top(LINE, cx), 120.0);

    let (page, cx) = show(Around::Nothing, vec![], cx);
    change(&page, cx, |page| {
        page.rows.sync([100].into_iter().chain(0..20).collect());
        page.failures = vec![failure(1, LINE, SHORT)];
    });
    settle(cx);
    assert_eq!(span(LINE, cx), (84.0, 100.0), "a new line in a moved row");
}

#[gpui::test]
fn a_new_line_in_the_row_that_is_typed_in_out_of_view_is_shown(cx: &mut TestAppContext) {
    let (page, cx) = show(Around::Nothing, vec![], cx);
    let focus = page.read_with(cx, |page, _| page.focus.clone());
    cx.update(|window, cx| window.focus(&focus, cx));
    change(&page, cx, |page| page.rows.keep_focused(Some((0, focus))));
    wheel(-400.0, cx);
    change(&page, cx, |page| {
        page.failures = vec![failure(0, LINE, SHORT)]
    });
    settle(cx);
    let (start, end) = span(LINE, cx);
    assert!(start >= 0.0 && end <= HEIGHT, "{start} to {end}");
}

#[gpui::test]
fn a_declared_settings_page_shows_a_new_line_and_keeps_its_place_over_a_standing_one(
    cx: &mut TestAppContext,
) {
    let (page, cx) = show(Around::Settings, vec![], cx);
    let start = top(row_id(0), cx);
    assert!(top(row_id(1), cx) < 300.0 && span(row_id(1), cx).1 > 284.0);
    change(&page, cx, |page| {
        page.failures = vec![failure(1, LINE, SHORT)]
    });
    assert!(settle(cx) <= 1);
    assert_eq!(span(LINE, cx), (284.0, 300.0));
    assert_eq!(settle(cx), 0);
    assert!(top(row_id(0), cx) < start);

    for _ in 0..3 {
        wheel_page(-100.0, cx);
    }
    assert!(cx.debug_bounds(LINE).is_none());
    let away = top(row_id(2), cx);
    for back in 1..=6 {
        wheel_page(30.0, cx);
        assert_eq!(top(row_id(2), cx), away + 30.0 * back as f32);
    }
    assert!(cx.debug_bounds(LINE).is_some());

    let (_, cx) = show(Around::Settings, vec![failure(1, LINE, SHORT)], cx);
    redraw(cx);
    assert_eq!(top(row_id(0), cx), start, "opened at its top");
}

/// As [`wheel`], over the content of the settings page.
fn wheel_page(delta: f32, cx: &mut VisualTestContext) {
    let position = point(px(500.), px(200.));
    cx.simulate_mouse_move(position, None, Modifiers::none());
    cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(delta))),
        ..Default::default()
    });
    settle(cx);
}

#[gpui::test]
fn of_new_lines_on_a_settings_page_the_first_one_is_shown(cx: &mut TestAppContext) {
    for (second, scrolled) in [(1, -60.0), (2, -142.0)] {
        let (page, cx) = show(Around::Settings, vec![], cx);
        wheel_page(scrolled, cx);
        let start = top(row_id(0), cx);
        assert!(cx.debug_bounds(row_id(second)).is_some());
        change(&page, cx, |page| {
            page.failures = vec![failure(0, LINE, SHORT), failure(second, SECOND, SHORT)];
        });
        settle(cx);
        assert_eq!(top(row_id(0), cx), start, "second in row {second}");
        change(&page, cx, |page| page.failures[1].text = OTHER);
        settle(cx);
        assert_eq!(span(SECOND, cx), (284.0, 300.0));
    }
}

#[gpui::test]
fn a_list_in_a_row_of_a_settings_page_and_the_page_both_show_a_new_line(cx: &mut TestAppContext) {
    let (page, cx) = show(Around::ListInSettings, vec![], cx);
    wheel_page(-160.0, cx);
    let list = top(row_id(0), cx);
    assert!(list < 300.0 && list + HEIGHT > 300.0, "half seen: {list}");
    change(&page, cx, |page| {
        page.failures = vec![failure(12, LINE, SHORT)]
    });
    settle(cx);
    assert!(cx.debug_bounds(LINE).is_none());
    change(&page, cx, |page| {
        page.failures = vec![failure(2, SECOND, SHORT)]
    });
    settle(cx);
    assert_eq!(span(SECOND, cx), (284.0, 300.0));
}
