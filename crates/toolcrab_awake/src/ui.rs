//! The keep-awake button of the quick strip (gpui). A click runs `awake.set` through the app's
//! command entry, like the CLI and MCP do.

use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{App, Context, Task, Window};
use serde_json::json;
use toolcrab_core::Command;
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

/// The keep-awake quick item.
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
        toolcrab_ui::quick_toggle("quick-awake", Lucide::Coffee, on, false, tooltip(on)).on_click(
            move |_, _, cx| {
                dispatch(Command::new(crate::SET, json!({})), cx);
                entity.update(cx, |_, cx| cx.notify());
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tooltip_says_the_state() {
        assert_eq!(tooltip(true), "Keep awake: on");
        assert_eq!(tooltip(false), "Keep awake: off");
    }
}
