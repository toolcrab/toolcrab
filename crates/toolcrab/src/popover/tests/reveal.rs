//! A failure line that appears in the body of a tab is brought into view, once; one that stands
//! there when the tab opens moves nothing. The tools drawn here serve the main window's tests too.

use gpui::{
    AnyElement, Entity, Modifiers, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext,
    point, size,
};
use toolcrab_core::{Feature, Registry, Settings};
use toolcrab_ui::attention::Tone;
use toolcrab_ui::failure_line::failure_line;
use toolcrab_ui::feature::{FeatureUi, SectionContext, SectionSpec, UiRegistry};
use toolcrab_ui::rows::Rows;

use super::*;

pub(crate) const FIRST: &str = "color";
pub(crate) const SECOND: &str = "timer";
pub(crate) const LINE: &str = "reveal-failure";
pub(crate) const SHORT: &str = "The disk is full.";
const BODY: &str = "popover-body";
const LIST: &str = "reveal-list";
const TOP: &str = "reveal-top";
const ROW: f32 = 40.0;

struct Running(&'static str);

impl Feature for Running {
    fn id(&self) -> &'static str {
        self.0
    }

    fn start(&mut self) -> anyhow::Result<()> {
        Ok(())
    }

    fn stop(&mut self) {}
}

/// A tool whose view is a [`Page`].
struct PageTool(&'static str);

impl FeatureUi for PageTool {
    fn id(&self) -> &'static str {
        self.0
    }

    fn section(&self) -> Option<SectionSpec> {
        Some(SectionSpec {
            title_key: toolcrab_ui::key!("color.section.title"),
            icon: Lucide::Pipette,
            shows_clipboard: false,
        })
    }

    fn build_section(&self, _: &SectionContext, _: &mut Window, cx: &mut App) -> Option<Section> {
        Some(Section {
            id: self.0,
            title_key: toolcrab_ui::key!("color.section.title"),
            icon: Lucide::Pipette.into(),
            view: cx.new(|_| Page::default()).into(),
            height: Rc::new(|_| 0.0),
            focus: Rc::new(|_, _| {}),
            preferred_width: None,
        })
    }
}

/// `above` pt, a list, a failure line, `below` pt.
#[derive(Default)]
pub(crate) struct Page {
    pub(crate) above: f32,
    /// 100 pt high; its first row holds a failure line.
    list: Option<Rows<usize>>,
    pub(crate) line: Option<String>,
    pub(crate) below: f32,
    draws: usize,
}

fn space(height: f32) -> AnyElement {
    div().flex_none().h(px(height)).into_any_element()
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.draws += 1;
        let row = |_: &mut Self, ix, _: &mut Window, cx: &mut Context<Self>| {
            let line = (ix == 0).then(|| failure_line(LINE, Tone::Error, SHORT, cx));
            let row = div().flex().flex_col().w_full();
            row.child(space(ROW)).children(line).into_any_element()
        };
        let list = (self.list.as_ref()).map(|rows| rows.list(cx.processor(row)));
        let list = list.map(|list| {
            let frame = div().debug_selector(|| LIST.into()).flex_none();
            frame.h(px(100.0)).child(list.size_full())
        });
        let line = self.line.clone();
        div()
            .flex()
            .flex_col()
            .w_full()
            .child(div().debug_selector(|| TOP.into()).flex_none().h(px(1.0)))
            .child(space(self.above))
            .children(list)
            .children(line.map(|line| failure_line(LINE, Tone::Error, line, cx)))
            .child(space(self.below))
    }
}

/// An app with two running tools, [`FIRST`] and [`SECOND`]. Without motion only the areas ask for
/// frames of their own.
pub(crate) fn set_up(cx: &mut App) {
    gpui_component::init(cx);
    cx.set_reduce_motion(true);
    crate::settings::store_for_test(cx, Settings::default());
    let mut registry = Registry::default();
    for id in [FIRST, SECOND] {
        registry.register(Box::new(Running(id)));
    }
    assert!(registry.sync(&|_| true).is_empty());
    cx.set_global(Features(registry));
    let tools = [FIRST, SECOND].map(|id| Rc::new(PageTool(id)) as Rc<dyn FeatureUi>);
    cx.set_global(UiRegistry(tools.to_vec()));
    crate::features::install_host(cx);
    init(cx);
    main_window::init(cx);
}

pub(crate) fn page_of(id: &str, sections: &[Section]) -> Entity<Page> {
    let section = sections.iter().find(|section| section.id == id);
    let view = section.expect("the tool is built").view.clone();
    view.downcast().expect("its view is a page")
}

pub(crate) fn change(
    page: &Entity<Page>,
    cx: &mut VisualTestContext,
    change: impl FnOnce(&mut Page),
) {
    page.update(cx, |page, cx| {
        change(page);
        cx.notify();
    });
    cx.run_until_parked();
}

/// Delivers next frames until none is asked for; how many it took.
#[track_caller]
pub(crate) fn settle(cx: &mut VisualTestContext) -> usize {
    cx.run_until_parked();
    for frames in 0..10 {
        if cx.update(|window, cx| window.simulate_next_frame(cx)) == 0 {
            return frames;
        }
        cx.run_until_parked();
    }
    panic!("the window never settles");
}

#[track_caller]
fn span(id: &'static str, cx: &mut VisualTestContext) -> (f32, f32) {
    let bounds = cx.debug_bounds(id).expect(id);
    (bounds.top().as_f32(), bounds.bottom().as_f32())
}

/// How far the page on show in the box `body` is scrolled.
#[track_caller]
pub(crate) fn offset(body: &'static str, cx: &mut VisualTestContext) -> f32 {
    span(TOP, cx).0 - span(body, cx).0
}

pub(crate) fn wheel(over: &'static str, by: f32, cx: &mut VisualTestContext) {
    let position = cx.debug_bounds(over).expect(over).center();
    cx.simulate_mouse_move(position, None, Modifiers::none());
    cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.0), px(by))),
        ..Default::default()
    });
    settle(cx);
}

/// `page`, on show in the box `body`, gets a line under the fold: it is in view one frame later,
/// the person can scroll away, and a new text is shown again.
#[track_caller]
pub(crate) fn assert_a_new_line_comes_into_view(
    page: &Entity<Page>,
    body: &'static str,
    cx: &mut VisualTestContext,
) {
    change(page, cx, |page| (page.above, page.below) = (2_000.0, 300.0));
    settle(cx);
    assert_eq!(offset(body, cx), 0.0);
    let draws = page.read_with(cx, |page, _| page.draws);
    change(page, cx, |page| page.line = Some(SHORT.into()));
    assert!(span(LINE, cx).0 > span(body, cx).1, "one frame late");
    assert_eq!(settle(cx), 1);
    let drawn = page.read_with(cx, |page, _| page.draws);
    assert_eq!(drawn, draws + 2, "nothing goes on drawing");
    assert_eq!(span(LINE, cx).1, span(body, cx).1, "no further than needed");
    let shown = offset(body, cx);
    wheel(body, 150.0, cx);
    assert_eq!(offset(body, cx), shown + 150.0, "the person scrolls away");
    change(page, cx, |page| {
        page.line = Some("The file is gone.".into())
    });
    settle(cx);
    assert_eq!(offset(body, cx), shown, "a new text");
}

/// A page shorter than the box does not move for a new line; a line higher than the box shows its
/// top.
#[track_caller]
pub(crate) fn assert_the_edges_hold(
    page: &Entity<Page>,
    body: &'static str,
    cx: &mut VisualTestContext,
) {
    change(page, cx, |page| page.above = 50.0);
    settle(cx);
    change(page, cx, |page| page.line = Some(SHORT.into()));
    assert_eq!(settle(cx), 0, "no frame is asked for");
    assert_eq!(offset(body, cx), 0.0);
    change(page, cx, |page| page.line = Some(SHORT.repeat(400)));
    settle(cx);
    let (line, area) = (span(LINE, cx), span(body, cx));
    assert!(line.1 - line.0 > area.1 - area.0, "higher than the box");
    assert_eq!(line.0, area.0);
}

/// The popover on tab [`FIRST`].
fn open_popover(cx: &mut TestAppContext) -> VisualTestContext {
    cx.update(|cx| {
        set_up(cx);
        toggle_app(None, Some(FIRST), cx);
    });
    let mut cx = VisualTestContext::from_window(cx.windows()[0], cx);
    cx.simulate_resize(size(px(WIDTH), px(400.0)));
    settle(&mut cx);
    cx
}

fn page(id: &str, cx: &mut VisualTestContext) -> Entity<Page> {
    cx.read(|cx| {
        let open = cx.global::<PopoverUi>().0.as_ref().unwrap();
        page_of(id, &open.view.upgrade().unwrap().read(cx).sections)
    })
}

fn switch(id: &'static str, cx: &mut VisualTestContext) {
    cx.update(|_, cx| cx.defer(move |cx| toggle_app(None, Some(id), cx)));
    cx.run_until_parked();
    assert_eq!(cx.read(shown_section), Some(id));
}

#[gpui::test]
fn a_line_that_appears_under_the_fold_of_a_tab_comes_into_view(cx: &mut TestAppContext) {
    let cx = &mut open_popover(cx);
    let first = page(FIRST, cx);
    assert_a_new_line_comes_into_view(&first, BODY, cx);
}

#[gpui::test]
fn a_tab_opens_at_its_top_whatever_line_stands_in_it(cx: &mut TestAppContext) {
    let cx = &mut open_popover(cx);
    let (first, second) = (page(FIRST, cx), page(SECOND, cx));
    change(&first, cx, |page| page.above = 2_000.0);
    change(&second, cx, |page| {
        (page.above, page.below) = (1_000.0, 500.0);
        page.line = Some(SHORT.into());
    });
    settle(cx);
    wheel(BODY, -300.0, cx);
    assert_eq!(offset(BODY, cx), -300.0);
    for (tab, scrolled) in [(SECOND, -200.0), (FIRST, -300.0), (SECOND, 0.0)] {
        switch(tab, cx);
        assert_eq!(settle(cx), 0, "{tab} asks for no frame");
        assert_eq!(offset(BODY, cx), 0.0, "{tab}");
        wheel(BODY, scrolled, cx);
        assert_eq!(offset(BODY, cx), scrolled, "{tab}");
    }
}

#[gpui::test]
fn the_edges_hold_in_a_tab(cx: &mut TestAppContext) {
    let cx = &mut open_popover(cx);
    let first = page(FIRST, cx);
    assert_the_edges_hold(&first, BODY, cx);
}

#[gpui::test]
fn a_row_with_a_standing_line_that_comes_back_does_not_move_the_tab(cx: &mut TestAppContext) {
    let cx = &mut open_popover(cx);
    let first = page(FIRST, cx);
    change(&first, cx, |page| {
        let mut rows = Rows::new(px(ROW));
        rows.sync((0..30).collect());
        page.list = Some(rows);
        (page.above, page.below) = (100.0, 900.0);
    });
    settle(cx);
    wheel(TOP, -50.0, cx);
    assert_eq!(offset(BODY, cx), -50.0, "the wheel moves the tab");
    for _ in 0..10 {
        wheel(LIST, -60.0, cx);
        assert_eq!(offset(BODY, cx), -50.0, "the list takes the wheel");
    }
    assert!(cx.debug_bounds(LINE).is_none(), "the row is not built");
    for _ in 0..10 {
        wheel(LIST, 60.0, cx);
        assert_eq!(offset(BODY, cx), -50.0);
    }
    let (line, list) = (span(LINE, cx), span(LIST, cx));
    assert_eq!(line.0, list.0 + ROW, "the list is back at its top");
    wheel(LIST, 30.0, cx);
    assert_eq!(offset(BODY, cx), -20.0, "at its end the tab moves");
}
