//! The window's shortcuts go on after the focused control leaves the window: the opacity slider of
//! the General page, which takes no focus while it is locked.

use gpui::{Modifiers, TestAppContext, VisualTestContext};
use serde_json::json;
use toolcrab_core::{Registry, Settings};
use toolcrab_ui::glass::System;
use toolcrab_ui::host;

use super::*;
use crate::backdrop::tests::MAC;
use crate::features::Features;

/// The main window on the General page, high enough to draw the whole page.
fn open(cx: &mut TestAppContext) -> VisualTestContext {
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::settings::store_for_test(cx, Settings::default());
        cx.set_global(Features(Registry::default()));
        cx.set_global(UiRegistry(Vec::new()));
        crate::features::install_host(cx);
        crate::backdrop::system_changed(MAC, cx);
        popover::init(cx);
        init(cx);
        show_settings(SettingsPage::GENERAL, cx);
    });
    let mut cx = VisualTestContext::from_window(cx.windows()[0], cx);
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1000.0), px(3000.0)));
    cx.run_until_parked();
    cx
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(selector).expect(selector).center();
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
}

fn window_focus(cx: &mut VisualTestContext) -> FocusHandle {
    cx.read(|cx| {
        let view = cx.global::<OpenWindow>().1.upgrade().unwrap();
        view.read(cx).focus.clone()
    })
}

fn focused(cx: &mut VisualTestContext) -> Option<FocusHandle> {
    cx.update(|window, cx| window.focused(cx))
}

/// Gives the slider the focus with a click and checks that it has the keys.
fn focus_slider(cx: &mut VisualTestContext) {
    click("window-opacity", cx);
    let opacity = |cx: &mut VisualTestContext| {
        cx.read(|cx| crate::backdrop::chosen(crate::settings::get(cx)).1)
    };
    let clicked = opacity(cx);
    cx.simulate_keystrokes("right");
    assert!(opacity(cx) > clicked, "the slider has the keys");
    assert_ne!(focused(cx), Some(window_focus(cx)));
}

fn choose_solid(cx: &mut VisualTestContext) {
    cx.update(|_, cx| host::store("general.window_background", json!("solid"), cx));
    cx.run_until_parked();
}

fn change_system(system: System, cx: &mut VisualTestContext) {
    cx.update(|_, cx| crate::backdrop::system_changed(system, cx));
    cx.run_until_parked();
}

/// The window has the focus, and its close shortcut closes it.
#[track_caller]
fn assert_shortcuts_work(cx: &mut VisualTestContext, why: &str) {
    assert_eq!(focused(cx), Some(window_focus(cx)), "{why}");
    cx.simulate_keystrokes(toolcrab_ui::primary!("w"));
    cx.run_until_parked();
    assert!(cx.windows().is_empty(), "still open: {why}");
}

#[gpui::test]
fn the_shortcuts_work_after_solid_is_chosen_from_the_list(cx: &mut TestAppContext) {
    let mut cx = open(cx);
    focus_slider(&mut cx);
    click("window-background", &mut cx);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    let kind = cx.read(|cx| crate::backdrop::chosen(crate::settings::get(cx)).0);
    assert_eq!(kind.as_config(), "solid");
    assert_shortcuts_work(&mut cx, "chosen from the list");
}

#[gpui::test]
fn the_shortcuts_work_after_an_agent_sets_solid(cx: &mut TestAppContext) {
    let mut cx = open(cx);
    focus_slider(&mut cx);
    choose_solid(&mut cx);
    assert_shortcuts_work(&mut cx, "set by an agent");
}

#[gpui::test]
fn the_shortcuts_work_after_a_system_setting_locks_the_slider(cx: &mut TestAppContext) {
    let reduce_transparency = System {
        reduce_transparency: true,
        ..MAC
    };
    let increase_contrast = System {
        increase_contrast: true,
        ..MAC
    };
    for (system, why) in [
        (reduce_transparency, "Reduce Transparency"),
        (increase_contrast, "Increase Contrast"),
    ] {
        let mut cx = open(cx);
        focus_slider(&mut cx);
        change_system(system, &mut cx);
        assert_shortcuts_work(&mut cx, why);
    }
}

#[gpui::test]
fn a_control_still_in_the_window_keeps_the_focus(cx: &mut TestAppContext) {
    let mut cx = open(cx);
    cx.update(|window, cx| window.focus_next(cx));
    cx.run_until_parked();
    let field = focused(&mut cx);
    assert!(field.is_some());
    assert_ne!(field, Some(window_focus(&mut cx)));
    choose_solid(&mut cx);
    assert_eq!(focused(&mut cx), field, "the slider locks elsewhere");

    // An unlocked slider is itself such a control.
    cx.update(|_, cx| host::store("general.window_background", json!("blur"), cx));
    cx.run_until_parked();
    focus_slider(&mut cx);
    let slider = focused(&mut cx);
    cx.update(|_, cx| host::store("general.window_background", json!("transparent"), cx));
    cx.run_until_parked();
    assert_eq!(
        focused(&mut cx),
        slider,
        "another kind that keeps it unlocked"
    );
}
