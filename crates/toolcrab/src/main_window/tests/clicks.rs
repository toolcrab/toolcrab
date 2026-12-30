//! A row of fast clicks in the window counts once, whatever comes under the pointer.

use gpui::{Pixels, Point, TestAppContext, VisualTestContext, point};
use toolcrab_core::{Feature, Registry, Settings};
use toolcrab_ui::feature::{FeatureUi, SectionContext, SectionSpec};

use super::*;
use crate::features::Features;
use crate::settings_window::agents_page::tests::click;

const TO_SETTINGS: &str = "main-window-to-settings";
const TO_TOOLS: &str = "main-window-to-tools";
const COLOR: &str = "main-window-tool-color";
const TIMER: &str = "main-window-tool-timer";
const LAUNCHER: &str = "main-window-tool-launcher";

struct Idle(&'static str);

impl Feature for Idle {
    fn id(&self) -> &'static str {
        self.0
    }

    fn start(&mut self) -> anyhow::Result<()> {
        Ok(())
    }

    fn stop(&mut self) {}
}

/// A tool with an empty view, by its id.
struct EmptyTool(&'static str);

impl FeatureUi for EmptyTool {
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
            view: cx.new(|_| gpui::Empty).into(),
            height: Rc::new(|_| 0.0),
            focus: Rc::new(|_, _| {}),
            preferred_width: None,
        })
    }
}

/// The main window on tool `shown`, with three empty tools: the colour picker, the timer and the
/// launcher.
fn open(shown: &'static str, cx: &mut TestAppContext) -> VisualTestContext {
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::settings::store_for_test(cx, Settings::default());
        let ids = ["color", "timer", toolcrab_launcher::ID];
        let mut registry = Registry::default();
        for id in ids {
            registry.register(Box::new(Idle(id)));
        }
        assert!(registry.sync(&|_| true).is_empty());
        cx.set_global(Features(registry));
        cx.set_global(UiRegistry(
            ids.map(|id| Rc::new(EmptyTool(id)) as Rc<dyn FeatureUi>)
                .to_vec(),
        ));
        crate::features::install_host(cx);
        popover::init(cx);
        init(cx);
        show_tool(shown, cx);
    });
    let mut cx = VisualTestContext::from_window(cx.windows()[0], cx);
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1000.0), px(700.0)));
    cx.run_until_parked();
    cx
}

#[track_caller]
fn center(selector: &'static str, cx: &mut VisualTestContext) -> Point<Pixels> {
    cx.debug_bounds(selector).expect(selector).center()
}

fn nav(cx: &mut VisualTestContext) -> Nav {
    cx.read(|cx| {
        let view = cx.global::<OpenWindow>().1.upgrade().unwrap();
        view.read(cx).nav
    })
}

#[gpui::test]
fn a_double_click_on_the_pinned_row_changes_the_mode_once(cx: &mut TestAppContext) {
    let mut cx = open(home::ID, cx);
    let place = center(TO_SETTINGS, &mut cx);
    for (mode, next) in [(Mode::Settings, TO_TOOLS), (Mode::Tools, TO_SETTINGS)] {
        click(&mut cx, place, 1);
        assert_eq!(nav(&mut cx).mode, mode);
        let replaced = cx.debug_bounds(next).expect(next);
        assert!(replaced.contains(&place), "{next} took the place");
        for later in [2, 3] {
            click(&mut cx, place, later);
            assert_eq!(nav(&mut cx).mode, mode, "click {later}");
        }
    }
}

#[gpui::test]
fn a_later_click_of_a_row_that_began_elsewhere_opens_no_tool(cx: &mut TestAppContext) {
    let mut cx = open("color", cx);
    let (color, timer) = (center(COLOR, &mut cx), center(TIMER, &mut cx));
    let launcher = center(LAUNCHER, &mut cx);
    let mut rows = [color.y, timer.y, launcher.y];
    rows.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let home = point(color.x, rows[0] - (rows[1] - rows[0]));
    for (place, tool) in [(timer, "timer"), (home, home::ID), (color, "color")] {
        let before = nav(&mut cx);
        for later in [2, 3] {
            click(&mut cx, place, later);
            assert_eq!(nav(&mut cx), before, "{tool}, click {later}");
        }
        click(&mut cx, place, 1);
        assert_eq!(nav(&mut cx).tool, Some(tool), "a click of its own");
    }
}

#[gpui::test]
fn a_later_click_of_a_row_that_opened_a_tool_opens_no_settings(cx: &mut TestAppContext) {
    let mut cx = open("color", cx);
    let gear = center("main-window-tool-settings", &mut cx);
    let before = nav(&mut cx);
    click(&mut cx, gear, 2);
    assert_eq!(nav(&mut cx), before);
    click(&mut cx, gear, 1);
    let after = nav(&mut cx);
    assert_eq!(after.mode, Mode::Settings);
    assert_eq!(after.page, SettingsPage("color"));
}

#[gpui::test]
fn a_later_click_of_a_row_that_opened_the_launcher_tool_opens_no_window(cx: &mut TestAppContext) {
    let mut cx = open(toolcrab_launcher::ID, cx);
    let button = center("main-window-launcher", &mut cx);
    click(&mut cx, button, 2);
    assert_eq!(cx.windows().len(), 1);
    assert!(!cx.update(|_, cx| crate::launcher_window::is_open(cx)));
}
