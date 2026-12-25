use std::time::SystemTime;

use gpui::{AnyWindowHandle, TestAppContext, VisualTestContext};
use toolcrab_core::{Feature, Registry, Settings};
use toolcrab_launcher::service::launcher::System;
use toolcrab_platform::{AppId, AppListing, DisplayId};
use toolcrab_ui::feature::{FeatureUi, HasUi, SectionContext, SectionSpec, UiRegistry};
use toolcrab_ui::host::Host;
use toolcrab_ui::testing::quiet_host;

use super::*;

mod opener;

fn rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
    ScreenRect {
        x,
        y,
        width,
        height,
    }
}

/// A display at `frame` under a menu bar 24 points tall.
fn display(x: f64, y: f64, width: f64, height: f64) -> Display {
    Display {
        id: DisplayId(1),
        frame: rect(x, y, width, height),
        visible: rect(x, y + 24.0, width, height - 24.0),
        scale: 2.0,
    }
}

const ROOMY: f32 = 10_000.0;

#[test]
fn it_is_centred_a_bit_above_the_middle_and_every_height_keeps_the_top_edge() {
    let displays = [display(0.0, 0.0, 1440.0, 900.0)];
    let at = |wanted| place(Some((10.0, 10.0)), &displays, wanted);
    let tall = at(ROOMY);
    assert_eq!((tall.width, tall.height), (640.0, 640.0), "capped");
    assert_eq!(tall.x, 400.0);
    let (above, below) = (tall.y - 24.0, 900.0 - tall.y - tall.height);
    assert!(above > 0.0 && above < below, "{above} {below}");
    for (wanted, height) in [
        (0.0, MIN_HEIGHT),
        (MIN_HEIGHT, MIN_HEIGHT),
        (MIN_HEIGHT + 1.0, MIN_HEIGHT + 1.0),
        (MAX_HEIGHT, MAX_HEIGHT),
        (MAX_HEIGHT + 1.0, MAX_HEIGHT),
    ] {
        let frame = at(wanted);
        assert_eq!(frame.height, f64::from(height), "{wanted}");
        assert_eq!((frame.x, frame.y), (tall.x, tall.y), "{wanted}");
    }
}

#[test]
fn it_goes_to_the_display_under_the_pointer_whatever_its_origin() {
    let displays = [
        display(0.0, 0.0, 1440.0, 900.0),
        display(1440.0, -300.0, 1920.0, 1080.0),
        display(-1280.0, 100.0, 1280.0, 800.0),
    ];
    for (index, pointer) in [
        (0, (700.0, 400.0)),
        (1, (1440.0, -300.0)),
        (2, (-1.0, 100.0)),
    ] {
        let frame = place(Some(pointer), &displays, ROOMY);
        let shown = displays[index].visible;
        let left = frame.x - shown.x;
        let right = shown.x + shown.width - frame.x - frame.width;
        assert_eq!(left, right, "display {index}");
        assert!(frame.y > shown.y, "display {index}");
        assert!(frame.y + frame.height < shown.y + shown.height);
    }
    let primary = place(Some((700.0, 400.0)), &displays, ROOMY);
    assert_eq!(place(Some((9000.0, 9000.0)), &displays, ROOMY), primary);
    assert_eq!(place(None, &displays, ROOMY), primary, "no pointer");
}

#[test]
fn on_a_small_display_it_stays_inside_the_visible_area() {
    for (width, height) in [(1024.0, 600.0), (600.0, 420.0), (320.0, 240.0)] {
        let small = display(-50.0, 70.0, width, height);
        for wanted in [0.0, ROOMY] {
            let frame = place(Some((0.0, 100.0)), std::slice::from_ref(&small), wanted);
            let visible = small.visible;
            assert!(frame.x >= visible.x && frame.y >= visible.y, "{frame:?}");
            assert!(frame.x + frame.width <= visible.x + visible.width);
            assert!(frame.y + frame.height <= visible.y + visible.height);
            assert!(frame.height > 100.0, "{frame:?}");
        }
    }
}

#[test]
fn without_a_display_it_goes_to_the_origin_at_its_own_size() {
    for pointer in [None, Some((5.0, 5.0))] {
        assert_eq!(place(pointer, &[], ROOMY), rect(0.0, 0.0, 640.0, 640.0));
    }
}

#[test]
fn escape_inside_the_window_closes_it() {
    use gpui::{Action, KeyContext, Keymap, Keystroke};
    let keymap = Keymap::new(key_bindings());
    let escape = [Keystroke::parse("escape").unwrap()];
    for (stack, closes) in [
        (&[CONTEXT][..], true),
        (&[], false),
        (&["TrayPopover"], false),
    ] {
        let stack: Vec<KeyContext> = stack
            .iter()
            .map(|context| KeyContext::parse(context).unwrap())
            .collect();
        let (found, _) = keymap.bindings_for_input(&escape, &stack);
        let first = found.first().map(|binding| binding.action().name());
        let expected = closes.then(|| CloseLauncherWindow.name());
        assert_eq!(first, expected, "{stack:?}");
    }
}

struct NoApps;

impl System for NoApps {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }

    fn apps(&self) -> anyhow::Result<Vec<AppListing>> {
        Ok(Vec::new())
    }

    fn launch(&self, _: &AppId) -> anyhow::Result<()> {
        Ok(())
    }
}

/// Whether the test launcher runs.
struct Runs(bool);

impl Global for Runs {}

/// An app whose only feature is the launcher.
fn app(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        let mut settings = Settings::default();
        // Else an opening would search the real folders of the user who runs the tests.
        settings.set_key(ID, "files", false);
        crate::settings::store_for_test(cx, settings);
        cx.set_global(Runs(true));
        cx.set_global(Host {
            settings: crate::settings::get,
            is_running: |cx, id| id == ID && cx.global::<Runs>().0,
            close_panels: crate::features::close_panels,
            expected_width: crate::features::expected_width,
            leaves_panels: crate::panel_commands::leaves_panels,
            open_launcher: crate::features::open_launcher,
            ..quiet_host()
        });
        cx.set_global(Features(Registry::default()));
        let launcher = toolcrab_launcher::LauncherFeature::with_system(Box::new(NoApps)).ui();
        launcher.init(cx);
        launcher.install(cx);
        cx.set_global(UiRegistry(vec![launcher]));
        popover::init(cx);
        init(cx);
    });
}

/// The app's windows, once what was asked is done.
fn windows(cx: &mut TestAppContext) -> Vec<AnyWindowHandle> {
    cx.run_until_parked();
    cx.windows()
}

/// (the launcher window is open, the popover is open), with no other window left.
fn open_now(cx: &mut TestAppContext) -> (bool, bool) {
    let windows = windows(cx).len();
    let open = cx.update(|cx| (is_open(cx), popover::is_open(cx)));
    assert_eq!(windows, usize::from(open.0) + usize::from(open.1));
    open
}

const NEITHER: (bool, bool) = (false, false);
const LAUNCHER: (bool, bool) = (true, false);
const POPOVER: (bool, bool) = (false, true);

fn press_hotkey(cx: &mut TestAppContext) {
    let handled = cx.update(|cx| crate::tray::feature_hotkey(ID, cx));
    assert!(handled, "never the popover");
}

#[gpui::test]
fn the_hotkey_opens_the_window_and_closes_it_again(cx: &mut TestAppContext) {
    app(cx);
    for open in [LAUNCHER, NEITHER, LAUNCHER] {
        press_hotkey(cx);
        assert_eq!(open_now(cx), open);
    }
    // Closed by itself, as by a lost focus: the next press opens.
    let window = windows(cx)[0];
    window
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    assert_eq!(open_now(cx), NEITHER);
    press_hotkey(cx);
    assert_eq!(open_now(cx), LAUNCHER);
}

#[gpui::test]
fn asked_to_open_twice_it_stays_and_closing_twice_is_fine(cx: &mut TestAppContext) {
    app(cx);
    cx.update(open);
    let first = windows(cx);
    cx.update(open);
    assert_eq!(windows(cx), first, "the same window");
    assert!(cx.update(close));
    assert!(!cx.update(close));
    assert_eq!(open_now(cx), NEITHER);
}

#[gpui::test]
fn only_one_of_the_panels_shows(cx: &mut TestAppContext) {
    app(cx);
    cx.update(|cx| popover::toggle_app(None, None, cx));
    assert_eq!(open_now(cx), POPOVER);
    press_hotkey(cx);
    assert_eq!(open_now(cx), LAUNCHER, "it closes the popover");
    cx.update(|cx| popover::toggle_app(None, None, cx));
    assert_eq!(open_now(cx), POPOVER, "and the popover closes it");
    press_hotkey(cx);
    cx.update(island::close_other_panels);
    assert_eq!(open_now(cx), NEITHER, "so does an island that opens");
    press_hotkey(cx);
    cx.update(crate::features::close_panels);
    assert_eq!(open_now(cx), NEITHER, "and what must see the screen");
}

#[gpui::test]
fn turned_off_the_launcher_closes_its_window_and_opens_none(cx: &mut TestAppContext) {
    app(cx);
    press_hotkey(cx);
    // Any change of the features asks again.
    cx.update(|cx| cx.update_global(|_: &mut Features, _| {}));
    assert_eq!(open_now(cx), LAUNCHER, "it still runs");
    cx.update(|cx| {
        cx.global_mut::<Runs>().0 = false;
        cx.update_global(|_: &mut Features, _| {});
    });
    assert_eq!(open_now(cx), NEITHER);
    press_hotkey(cx);
    cx.update(open);
    assert_eq!(open_now(cx), NEITHER);
}

#[gpui::test]
fn the_field_has_the_keyboard_and_the_first_escape_clears_its_text(cx: &mut TestAppContext) {
    app(cx);
    press_hotkey(cx);
    let mut window = VisualTestContext::from_window(windows(cx)[0], cx);
    window.simulate_input("zed");
    window.simulate_keystrokes("escape");
    assert_eq!(open_now(cx), LAUNCHER, "the text goes first");
    window.simulate_keystrokes("escape");
    assert_eq!(open_now(cx), NEITHER);
}

#[gpui::test]
fn a_press_on_the_empty_edge_leaves_escape_working(cx: &mut TestAppContext) {
    app(cx);
    press_hotkey(cx);
    let mut window = VisualTestContext::from_window(windows(cx)[0], cx);
    let corner = gpui::point(px(3.0), px(3.0));
    window.simulate_click(corner, gpui::Modifiers::default());
    window.simulate_keystrokes("escape");
    assert_eq!(open_now(cx), NEITHER);
}

/// A feature that does nothing, so no test starts a real one on the user's files.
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

/// Another tool of the main window, by its id.
struct OtherTool(&'static str);

const OTHER: &str = "color";

impl FeatureUi for OtherTool {
    fn id(&self) -> &'static str {
        self.0
    }

    fn section(&self) -> Option<SectionSpec> {
        Some(SectionSpec {
            title_key: toolcrab_ui::key!("color.section.title"),
            icon: toolcrab_ui::Lucide::Pipette,
            shows_clipboard: false,
        })
    }

    fn build_section(&self, _: &SectionContext, _: &mut Window, cx: &mut App) -> Option<Section> {
        Some(Section {
            id: self.0,
            title_key: toolcrab_ui::key!("color.section.title"),
            icon: toolcrab_ui::Lucide::Pipette.into(),
            view: cx.new(|_| gpui::Empty).into(),
            height: Rc::new(|_| 0.0),
            focus: Rc::new(|_, _| {}),
            preferred_width: None,
        })
    }
}

/// `app` with the launcher in the registry, on or off, as the quick strips ask it, and
/// `OtherTool`.
fn app_with_strip(on: bool, cx: &mut TestAppContext) {
    app(cx);
    cx.update(|cx| {
        let mut registry = Registry::default();
        registry.register(Box::new(Idle(ID)));
        registry.register(Box::new(Idle(OTHER)));
        assert!(registry.sync(&|id| on || id != ID).is_empty());
        cx.set_global(Features(registry));
        cx.global_mut::<UiRegistry>()
            .0
            .push(Rc::new(OtherTool(OTHER)));
    });
}

fn click(selector: &'static str, window: AnyWindowHandle, cx: &mut TestAppContext) {
    let mut window = VisualTestContext::from_window(window, cx);
    window.run_until_parked();
    let at = window.debug_bounds(selector).expect("drawn").center();
    window.simulate_click(at, gpui::Modifiers::default());
}

#[gpui::test]
fn the_quick_button_opens_the_window_and_closes_the_popover(cx: &mut TestAppContext) {
    app_with_strip(true, cx);
    cx.update(|cx| popover::toggle_app(None, None, cx));
    let panel = windows(cx)[0];
    click("quick-launcher-window", panel, cx);
    assert_eq!(open_now(cx), LAUNCHER);
    let first = windows(cx);
    cx.update(host::open_launcher);
    assert_eq!(windows(cx), first, "an open one stays");
}

#[gpui::test]
fn the_strips_have_the_button_first_and_only_while_the_launcher_runs(cx: &mut TestAppContext) {
    use crate::quick::{Place, shown};
    for (on, expected) in [(true, &["launcher.window"][..]), (false, &[])] {
        app_with_strip(on, cx);
        for place in [Place::Popover, Place::Island] {
            assert_eq!(cx.update(|cx| shown(place, cx)), expected, "{place:?}");
        }
    }
}

#[gpui::test]
fn the_apps_page_has_the_button_and_the_main_window_stays(cx: &mut TestAppContext) {
    const BUTTON: &str = "main-window-launcher";
    app_with_strip(true, cx);
    cx.update(|cx| crate::main_window::show_tool(crate::home::ID, cx));
    let main = windows(cx)[0];
    let drawn = |cx: &mut TestAppContext| {
        let mut window = VisualTestContext::from_window(main, cx);
        window.run_until_parked();
        window.debug_bounds(BUTTON).is_some()
    };
    assert!(!drawn(cx), "not on Home");
    cx.update(|cx| crate::main_window::show_tool(OTHER, cx));
    assert!(!drawn(cx), "not on another tool");
    cx.update(|cx| crate::main_window::show_tool(ID, cx));
    assert!(drawn(cx));
    click(BUTTON, main, cx);
    assert_eq!(windows(cx).len(), 2);
    assert!(cx.update(|cx| is_open(cx)));
    assert!(windows(cx).contains(&main));
}
