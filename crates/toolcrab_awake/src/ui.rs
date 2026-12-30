//! The keep-awake button of the quick strip (gpui). A click runs `awake.set` through the app's
//! command entry, like the CLI and MCP do.

use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{App, Context, Task, Window};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_ui::clicks::OnFirstClick as _;
use toolcrab_ui::{Lucide, QuickItem, QuickShape};

use crate::AwakeHandle;

pub const QUICK_ID: &str = "awake.keep";

/// How often the button looks again whether the process still runs (it may end by itself).
pub(crate) const RECHECK: Duration = Duration::from_secs(2);

/// Runs a command in the app; true when it succeeded.
pub type Dispatch = Rc<dyn Fn(Command, &mut App) -> bool>;

/// The tooltip for a state, in the user's language.
pub fn tooltip(on: bool) -> String {
    if on {
        toolcrab_ui::t!("awake.quick.on")
    } else {
        toolcrab_ui::t!("awake.quick.off")
    }
}

pub fn quick_item(handle: AwakeHandle, dispatch: Dispatch, cx: &mut App) -> QuickItem {
    let view = cx.new(|cx| AwakeButton::new(handle, dispatch, cx));
    QuickItem {
        id: QUICK_ID,
        title_key: toolcrab_ui::key!("awake.quick.title"),
        view: view.into(),
        shape: QuickShape::TOGGLE,
    }
}

struct AwakeButton {
    handle: AwakeHandle,
    dispatch: Dispatch,
    _recheck: Task<()>,
}

impl AwakeButton {
    fn new(handle: AwakeHandle, dispatch: Dispatch, cx: &mut Context<Self>) -> Self {
        let recheck = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(RECHECK).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        Self {
            handle,
            dispatch,
            _recheck: recheck,
        }
    }
}

impl Render for AwakeButton {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let on = self.handle.is_on();
        let dispatch = self.dispatch.clone();
        let entity = cx.entity();
        toolcrab_ui::quick_toggle("quick-awake", Lucide::Coffee, on, false, tooltip(on))
            .debug_selector(|| "quick-awake".into())
            .on_first_click(move |_, _, cx| {
                dispatch(Command::new(crate::SET, json!({})), cx);
                entity.update(cx, |_, cx| cx.notify());
            })
    }
}

#[cfg(test)]
mod tests {
    use gpui::{MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext};

    use super::*;
    use crate::AwakeFeature;
    use crate::service::tests::FakeSpawner;

    #[gpui::test]
    fn a_double_click_on_the_button_switches_keep_awake_once(cx: &mut TestAppContext) {
        let spawner = FakeSpawner::default();
        let feature = AwakeFeature::with_spawner(Box::new(spawner.clone()));
        let handle = feature.awake_handle();
        let runner = handle.clone();
        let dispatch: Dispatch = Rc::new(move |command, _| {
            assert_eq!(command, Command::new(crate::SET, json!({})));
            runner.set(None).is_ok()
        });
        cx.update(gpui_component::init);
        let shown = handle.clone();
        let (_, cx) = cx.add_window_view(|_, cx| AwakeButton::new(shown, dispatch, cx));
        cx.run_until_parked();
        let position = cx.debug_bounds("quick-awake").unwrap().center();
        let button = MouseButton::Left;
        for (row, on, failed) in [
            (1, true, None),
            (2, false, None),
            (3, false, Some(1)),
            (4, false, Some(2)),
        ] {
            spawner.0.lock().unwrap().fail = failed.is_some();
            for click_count in [1, 2, 3] {
                cx.simulate_event(MouseDownEvent {
                    button,
                    position,
                    click_count,
                    ..Default::default()
                });
                cx.simulate_event(MouseUpEvent {
                    button,
                    position,
                    click_count,
                    ..Default::default()
                });
                cx.run_until_parked();
                assert_eq!(handle.is_on(), on, "row {row}, click {click_count}");
                let failures = handle.failure().map(|failure| failure.number);
                assert_eq!(failures, failed, "row {row}, click {click_count}");
            }
        }
    }

    #[test]
    fn the_tooltip_says_the_state() {
        assert_eq!(tooltip(true), "Keep awake: on");
        assert_eq!(tooltip(false), "Keep awake: off");
    }
}
