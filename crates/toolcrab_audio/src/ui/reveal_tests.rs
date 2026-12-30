//! A failure line that appears in the page of the strips is brought into view, once; one that
//! stands there when the page or the panel of a strip opens moves nothing.
//!
//! Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.

use gpui::{Modifiers, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, size};
use toolcrab_platform::{BoostProblem, TapError};

use super::tests::{MUSIC, running_model};
use super::*;
use crate::service::{Lost, ReplayProblem};
use crate::tests::Setup;

const BROWSER: &str = "com.example.Browser";
const LINE: &str = "eq-problem";
const HEIGHT: f32 = 300.0;

#[derive(Clone, Copy)]
enum Failure {
    Gone,
    Equalizer,
}

/// The strips in a window lower than their page.
struct Page<'a> {
    _setup: Setup,
    model: Entity<AudioModel>,
    section: Entity<MixerSection>,
    cx: &'a mut VisualTestContext,
}

fn fail(model: &mut AudioModel, key: &str, failure: Option<Failure>) {
    let mut apps = model.apps.iter_mut();
    let app = apps.find(|app| row_key(app) == key).expect(key);
    app.tap_error = matches!(failure, Some(Failure::Gone)).then_some(TapError::ProcessesGone);
    app.boost_problem = matches!(failure, Some(Failure::Equalizer)).then_some(ReplayProblem {
        lost: Lost::Equalizer,
        why: BoostProblem::CaptureFailed,
    });
}

impl Page<'_> {
    /// The page `height` high as it opens with strip `selected`; `failing` stand from the start.
    fn open<'a>(
        name: &str,
        height: f32,
        selected: Option<&str>,
        failing: &[&str],
        cx: &'a mut TestAppContext,
    ) -> Page<'a> {
        let rock = r#"{"version":1,"apps":{},"master_equalizer":"rock"}"#;
        let (setup, model) = running_model(name, rock, true, true, cx);
        cx.update(|cx| cx.set_reduce_motion(true));
        model.update(cx, |model, cx| {
            model.layout = MixerLayout::Strips;
            model.set_strip_scroll_to_panel(false);
            model.set_strip_selected(selected.map(str::to_string), cx);
            for key in failing {
                fail(model, key, Some(Failure::Gone));
            }
        });
        let shown = model.clone();
        let (section, cx) = cx.add_window_view(|window, cx| {
            MixerSection::new(shown, 800.0, Presentation::Window, window, cx)
        });
        cx.simulate_resize(size(px(800.0), px(height)));
        let mut page = Page {
            _setup: setup,
            model,
            section,
            cx,
        };
        page.settle();
        page
    }

    /// Delivers next frames until none is asked for; how many it took.
    #[track_caller]
    fn settle(&mut self) -> usize {
        self.cx.run_until_parked();
        for frames in 0..10 {
            if self.next_frame() == 0 {
                return frames;
            }
        }
        panic!("the window never settles");
    }

    fn next_frame(&mut self) -> usize {
        let asked = (self.cx).update(|window, cx| window.simulate_next_frame(cx));
        self.cx.run_until_parked();
        asked
    }

    fn set_failure(&mut self, key: &str, failure: Option<Failure>) {
        self.model.update(self.cx, |model, cx| {
            fail(model, key, failure);
            cx.notify();
        });
        self.cx.run_until_parked();
    }

    fn toggle(&mut self, key: &str) {
        self.section.update(self.cx, |section, cx| {
            section.change_strip(logic::StripChange::Toggle(key.into()), cx);
        });
        self.cx.run_until_parked();
    }

    fn scrolled(&mut self) -> f32 {
        let offset = |section: &MixerSection, _: &App| -section.page_scroll.offset().y.as_f32();
        self.section.read_with(self.cx, offset)
    }

    /// The top and the bottom of the page's box.
    fn seen(&mut self) -> (f32, f32) {
        let bounds = |section: &MixerSection, _: &App| section.page_scroll.bounds();
        let bounds = self.section.read_with(self.cx, bounds);
        (bounds.top().as_f32(), bounds.bottom().as_f32())
    }

    #[track_caller]
    fn line(&mut self) -> (f32, f32) {
        let bounds = self.cx.debug_bounds(LINE).expect(LINE);
        (bounds.top().as_f32(), bounds.bottom().as_f32())
    }

    #[track_caller]
    fn assert_line_under_the_fold(&mut self) {
        let (line, seen) = (self.line(), self.seen());
        assert!(line.0 >= seen.1, "{line:?} is under {seen:?}");
    }

    #[track_caller]
    fn assert_line_at_the_lower_edge(&mut self) {
        let (line, seen) = (self.line(), self.seen());
        assert!((line.1 - seen.1).abs() <= 1.0, "{line:?} in {seen:?}");
    }

    fn wheel(&mut self, by: f32) {
        let (top, bottom) = self.seen();
        let position = point(px(780.0), px((top + bottom) / 2.0));
        self.cx
            .simulate_mouse_move(position, None, Modifiers::none());
        self.cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.0), px(by))),
            ..Default::default()
        });
        self.settle();
    }
}

#[gpui::test]
fn a_line_that_appears_under_the_fold_comes_into_view(cx: &mut TestAppContext) {
    let mut page = Page::open("au-reveal-new", HEIGHT, Some(MUSIC), &[], cx);
    assert_eq!(page.scrolled(), 0.0);
    page.set_failure(MUSIC, Some(Failure::Gone));
    page.assert_line_under_the_fold();
    assert_eq!(page.settle(), 1);
    page.assert_line_at_the_lower_edge();
    let shown = page.scrolled();
    assert!(shown > 0.0);

    page.wheel(1_000.0);
    assert_eq!(page.scrolled(), 0.0, "the person scrolls away");
    page.set_failure(MUSIC, Some(Failure::Gone));
    assert_eq!(page.settle(), 0, "the same text");
    assert_eq!(page.scrolled(), 0.0, "the same text");

    page.set_failure(MUSIC, Some(Failure::Equalizer));
    page.settle();
    page.assert_line_at_the_lower_edge();
    assert!(page.scrolled() > 0.0, "a new text");

    page.wheel(1_000.0);
    page.set_failure(MUSIC, None);
    page.settle();
    assert_eq!(page.scrolled(), 0.0, "it goes");
    page.set_failure(MUSIC, Some(Failure::Gone));
    page.settle();
    assert_eq!(page.scrolled(), shown, "it comes again");
}

#[gpui::test]
fn a_line_that_is_in_view_moves_nothing(cx: &mut TestAppContext) {
    let mut page = Page::open("au-reveal-high", 1_400.0, Some(MUSIC), &[], cx);
    page.set_failure(MUSIC, Some(Failure::Gone));
    assert_eq!(page.settle(), 0, "no frame is asked for");
    assert_eq!(page.scrolled(), 0.0);
    page.line();
}

#[gpui::test]
fn a_page_opens_at_its_top_whatever_line_stands_in_it(cx: &mut TestAppContext) {
    let mut page = Page::open("au-reveal-standing", HEIGHT, Some(MUSIC), &[MUSIC], cx);
    assert_eq!(page.scrolled(), 0.0);
    page.assert_line_under_the_fold();
    for _ in 0..3 {
        page.section.update(page.cx, |_, cx| cx.notify());
        assert_eq!(page.settle(), 0, "no frame is asked for");
        assert_eq!(page.scrolled(), 0.0);
    }
}

#[gpui::test]
fn with_the_scroll_to_the_panel_off_a_selected_strip_leaves_the_page(cx: &mut TestAppContext) {
    let failing = [MUSIC, BROWSER];
    let mut page = Page::open("au-reveal-select", HEIGHT, None, &failing, cx);
    for key in [MUSIC, BROWSER, MUSIC] {
        page.toggle(key);
        page.settle();
        assert_eq!(page.scrolled(), 0.0, "{key}");
        page.assert_line_under_the_fold();
    }
    page.set_failure(MUSIC, Some(Failure::Equalizer));
    page.settle();
    page.assert_line_at_the_lower_edge();
}

#[gpui::test]
fn the_page_glides_to_the_panel_and_the_wheel_ends_it(cx: &mut TestAppContext) {
    for failing in [&[][..], &[MUSIC][..]] {
        let mut page = Page::open("au-reveal-glide", HEIGHT, None, failing, cx);
        let set = |model: &mut AudioModel, _: &mut Context<AudioModel>| {
            model.set_strip_scroll_to_panel(true);
        };
        page.model.update(page.cx, set);
        page.toggle(MUSIC);
        let mut before = 0.0;
        let gliding = |section: &MixerSection, _: &App| section.panel_scroll.is_some();
        let started = Instant::now();
        while page.section.read_with(page.cx, gliding) {
            assert!(started.elapsed() < Duration::from_secs(20), "it never ends");
            page.next_frame();
            let now = page.scrolled();
            assert!(now >= before, "{before} to {now}: only down");
            before = now;
        }
        page.settle();
        let target = page.section.read_with(page.cx, |section, _| {
            let scroll = &section.page_scroll;
            let (panel, view) = (scroll.bounds_for_item(1).unwrap(), scroll.bounds());
            logic::panel_scroll_target(
                0.0,
                (panel.top() - view.top()).as_f32(),
                panel.size.height.as_f32(),
                view.size.height.as_f32(),
                scroll.max_offset().y.as_f32(),
            )
        });
        assert!(target > 0.0);
        assert!((page.scrolled() - target).abs() <= 1.0, "at the panel");

        page.wheel(20.0);
        assert!((page.scrolled() - target + 20.0).abs() <= 1.0, "the wheel");
        page.toggle(MUSIC);
        page.toggle(MUSIC);
        assert!(page.section.read_with(page.cx, gliding));
        page.wheel(5.0);
        assert!(
            !page.section.read_with(page.cx, gliding),
            "the wheel ends it"
        );
        page.cx.update(|window, _| window.remove_window());
    }
}
