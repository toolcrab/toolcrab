//! A row of fast clicks on this page presses one button, whatever comes under the pointer.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    AnyElement, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point, Render, TestAppContext,
    VisualTestContext, Window, px, size,
};
use gpui_component::setting::Settings as SettingsView;
use toolcrab_core::Settings;

use super::*;
use crate::agents::once::{Once, Rule};
use crate::agents::permission::Questions;

struct Drawn<F>(F);

impl<F: Fn(&mut App) -> AnyElement + 'static> Render for Drawn<F> {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child((self.0)(cx))
    }
}

/// A window that draws `content`, in an app with default settings that are never saved.
pub(crate) fn draw(
    cx: &mut TestAppContext,
    content: impl Fn(&mut App) -> AnyElement + 'static,
) -> &mut VisualTestContext {
    cx.update(|cx| {
        gpui_component::init(cx);
        settings::store_for_test(cx, Settings::default());
    });
    let (_, window) = cx.add_window_view(|_, _| Drawn(content));
    window.simulate_resize(size(px(1000.0), px(700.0)));
    window.run_until_parked();
    window
}

/// The click number `click_count` of a row at `position`.
pub(crate) fn click(window: &mut VisualTestContext, position: Point<Pixels>, click_count: usize) {
    window.simulate_event(MouseDownEvent {
        position,
        button: MouseButton::Left,
        click_count,
        ..Default::default()
    });
    window.simulate_event(MouseUpEvent {
        position,
        button: MouseButton::Left,
        click_count,
        ..Default::default()
    });
    window.run_until_parked();
}

fn center(window: &mut VisualTestContext, selector: &'static str) -> Point<Pixels> {
    let bounds = window.debug_bounds(selector);
    bounds.unwrap_or_else(|| panic!("{selector}")).center()
}

fn is_at(window: &mut VisualTestContext, selector: &'static str, place: Point<Pixels>) -> bool {
    window
        .debug_bounds(selector)
        .is_some_and(|bounds| bounds.contains(&place))
}

fn page_of(group: Option<SettingGroup>) -> AnyElement {
    SettingsView::new("settings")
        .page(SettingPage::new("Agents").groups(group))
        .into_any_element()
}

fn waiting_ids(window: &mut VisualTestContext) -> Vec<u64> {
    window.update(|_, cx| once::waiting(cx).iter().map(|request| request.id).collect())
}

fn settles_one_request(first: &'static str, second: &'static str, cx: &mut TestAppContext) {
    let window = draw(cx, |cx| page_of(once_group(cx)));
    window.update(|_, cx| {
        for n in [1, 2] {
            cx.default_global::<Once>().ask(
                Instant::now(),
                "codex",
                "timer.start",
                json!({ "minutes": n }),
                vec![Rule::Switch(setting::PRIVACY_WRITE)],
                || "timer.start".into(),
            );
        }
        cx.refresh_windows();
    });
    window.run_until_parked();
    let place = center(window, first);
    click(window, place, 1);
    assert_eq!(waiting_ids(window), [2]);
    assert!(is_at(window, second, place), "the next request moved up");
    click(window, place, 2);
    assert_eq!(waiting_ids(window), [2], "the second click");
    click(window, place, 1);
    assert!(waiting_ids(window).is_empty(), "a click of its own");
}

#[gpui::test]
fn a_double_click_on_allow_once_allows_one_request(cx: &mut TestAppContext) {
    settles_one_request("agent-once-allow-1", "agent-once-allow-2", cx);
}

#[gpui::test]
fn a_double_click_on_dismiss_dismisses_one_request(cx: &mut TestAppContext) {
    settles_one_request("agent-once-dismiss-1", "agent-once-dismiss-2", cx);
}

fn permission_of(key: &str, window: &mut VisualTestContext) -> AgentPermission {
    window.update(|_, cx| setting::agent_permission(settings::get(cx), key))
}

#[gpui::test]
fn a_double_click_on_deny_does_not_allow_the_agent(cx: &mut TestAppContext) {
    let window = draw(cx, |cx| {
        page_of(Some(permission_items(
            SettingGroup::new(),
            "codex",
            None,
            cx,
        )))
    });
    window.update(|_, cx| {
        cx.default_global::<Questions>().raise("codex");
        cx.refresh_windows();
    });
    window.run_until_parked();
    let place = center(window, "agent-answer-codex-Deny");
    click(window, place, 1);
    assert_eq!(permission_of("codex", window), AgentPermission::DENIED);
    assert!(
        is_at(window, "agent-answer-codex-Allow", place),
        "Allow took the place of Deny"
    );
    click(window, place, 2);
    assert_eq!(permission_of("codex", window), AgentPermission::DENIED);
    click(window, place, 1);
    assert_eq!(permission_of("codex", window), AgentPermission::ALLOWED);
}

#[gpui::test]
fn forget_and_allow_take_no_later_click_of_a_row(cx: &mut TestAppContext) {
    for (button, stored) in [
        ("agent-answer-unnamed-Forget", AgentPermission::default()),
        ("agent-answer-unnamed-Allow", AgentPermission::ALLOWED),
    ] {
        let window = draw(cx, |cx| {
            let shared = Some("shared".to_string());
            page_of(Some(permission_items(
                SettingGroup::new(),
                UNNAMED,
                shared,
                cx,
            )))
        });
        window.update(|_, cx| permission::store(UNNAMED, Some(AgentPermission::DENIED), cx));
        window.run_until_parked();
        let place = center(window, button);
        click(window, place, 2);
        assert_eq!(permission_of(UNNAMED, window), AgentPermission::DENIED);
        click(window, place, 1);
        assert_eq!(permission_of(UNNAMED, window), stored, "{button}");
    }
}

#[gpui::test]
fn a_double_click_on_connect_update_or_disconnect_runs_one_operation(cx: &mut TestAppContext) {
    for (before, first, id, after, next, next_id) in [
        (
            Status::NotConnected,
            Action::Connect,
            "agent-action-Connect-0",
            Status::Connected,
            Action::Disconnect,
            "agent-action-Disconnect-0",
        ),
        (
            Status::Stale,
            Action::Update,
            "agent-action-Update-0",
            Status::Connected,
            Action::Disconnect,
            "agent-action-Disconnect-0",
        ),
        (
            Status::Connected,
            Action::Disconnect,
            "agent-action-Disconnect-0",
            Status::NotConnected,
            Action::Connect,
            "agent-action-Connect-0",
        ),
    ] {
        let runs = Rc::new(RefCell::new(Vec::new()));
        let noted = runs.clone();
        let window = draw(cx, move |_| {
            let status = if noted.borrow().is_empty() {
                &before
            } else {
                &after
            };
            let (button, disconnect) = agent_rows::offered(status);
            let beside = disconnect.then_some(Action::Disconnect);
            let buttons = beside.into_iter().chain(button).map(|action| {
                let noted = noted.clone();
                action_button(0, action, true, move |cx| {
                    noted.borrow_mut().push(action);
                    cx.refresh_windows();
                })
            });
            h_flex()
                .w_full()
                .justify_end()
                .gap_2()
                .children(buttons)
                .into_any_element()
        });
        let place = center(window, id);
        click(window, place, 1);
        assert!(is_at(window, next_id, place), "{next:?} took the place");
        click(window, place, 2);
        assert_eq!(*runs.borrow(), [first]);
        click(window, place, 1);
        assert_eq!(*runs.borrow(), [first, next], "a click of its own");
    }
}

#[gpui::test]
fn update_and_remove_of_the_usage_bridge_take_no_later_click_of_a_row(cx: &mut TestAppContext) {
    let runs = Rc::new(RefCell::new(Vec::new()));
    let noted = runs.clone();
    let window = draw(cx, move |_| {
        let noted = noted.clone();
        bridge_buttons(true, false, move |install, _| {
            noted.borrow_mut().push(install);
        })
        .into_any_element()
    });
    let update = center(window, "agents-bridge-update");
    let remove = center(window, "agents-bridge-remove");
    click(window, update, 2);
    click(window, remove, 2);
    assert!(runs.borrow().is_empty());
    click(window, update, 1);
    click(window, remove, 1);
    assert_eq!(*runs.borrow(), [true, false]);
}
