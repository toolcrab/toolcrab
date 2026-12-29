//! A failure line that appears in a tool is brought into view, once; one that stands there when
//! the tool opens moves nothing.

use gpui::{Entity, TestAppContext, VisualTestContext};

use super::*;
use crate::popover::tests::reveal::{
    FIRST, Page, SECOND, SHORT, assert_a_new_line_comes_into_view, assert_the_edges_hold, change,
    offset, page_of, set_up, settle, wheel,
};

const BODY: &str = "main-window-tool";

/// The main window on tool [`FIRST`].
fn open(cx: &mut TestAppContext) -> VisualTestContext {
    cx.update(|cx| {
        set_up(cx);
        show_tool(FIRST, cx);
    });
    let mut cx = VisualTestContext::from_window(cx.windows()[0], cx);
    cx.simulate_resize(size(px(1000.0), px(700.0)));
    settle(&mut cx);
    cx
}

fn page(id: &str, cx: &mut VisualTestContext) -> Entity<Page> {
    cx.read(|cx| {
        let view = cx.global::<OpenWindow>().1.upgrade().unwrap();
        page_of(id, &view.read(cx).tools)
    })
}

fn switch(id: &'static str, cx: &mut VisualTestContext) {
    cx.update(|_, cx| cx.defer(move |cx| show_tool(id, cx)));
    cx.run_until_parked();
}

#[gpui::test]
fn a_line_that_appears_under_the_fold_of_a_tool_comes_into_view(cx: &mut TestAppContext) {
    let cx = &mut open(cx);
    let first = page(FIRST, cx);
    assert_a_new_line_comes_into_view(&first, BODY, cx);
}

#[gpui::test]
fn a_tool_opens_at_its_top_whatever_line_stands_in_it(cx: &mut TestAppContext) {
    let cx = &mut open(cx);
    let (first, second) = (page(FIRST, cx), page(SECOND, cx));
    change(&first, cx, |page| page.above = 2_000.0);
    change(&second, cx, |page| {
        (page.above, page.below) = (1_000.0, 500.0);
        page.line = Some(SHORT.into());
    });
    settle(cx);
    wheel(BODY, -300.0, cx);
    assert_eq!(offset(BODY, cx), -300.0);
    for (tool, scrolled) in [(SECOND, -200.0), (FIRST, -300.0), (SECOND, 0.0)] {
        switch(tool, cx);
        assert_eq!(settle(cx), 0, "{tool} asks for no frame");
        assert_eq!(offset(BODY, cx), 0.0, "{tool}");
        wheel(BODY, scrolled, cx);
        assert_eq!(offset(BODY, cx), scrolled, "{tool}");
    }
}

#[gpui::test]
fn the_edges_hold_in_a_tool(cx: &mut TestAppContext) {
    let cx = &mut open(cx);
    let first = page(FIRST, cx);
    assert_the_edges_hold(&first, BODY, cx);
}
