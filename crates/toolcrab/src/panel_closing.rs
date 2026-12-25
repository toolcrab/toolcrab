//! When a panel window that takes the keyboard closes by itself: it lost focus, or a press
//! landed outside it. Esc is the panel's own key binding.

use std::cell::RefCell;
use std::rc::Rc;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{App, Context, Subscription, Task, Window};
use toolcrab_platform::{PointerEvent, PointerWatch, ScreenRect};

#[cfg(test)]
mod tests;

/// Removes a panel's window once it loses focus or a press lands outside it. The panel's view
/// keeps it: dropping it stops the watching.
pub(crate) struct ClosingWatch {
    _activation: Subscription,
    _presses: Option<Box<dyn PointerWatch>>,
    _close_on_press: Task<()>,
}

impl ClosingWatch {
    /// Watches `window`, whose frame is `panel` (global points) for as long as it is open.
    /// `opener` is the frame of the icon whose own click toggles the panel, as the panel opened
    /// (`None`: no icon opened it); `opener_now` reads that frame at each press, since the icon
    /// can move while the panel is open, and gives `None` where it is not known. `name` is what
    /// the log calls the panel.
    pub(crate) fn new<V: 'static>(
        name: &'static str,
        panel: ScreenRect,
        opener: Option<ScreenRect>,
        opener_now: fn(&App) -> Option<ScreenRect>,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Self {
        // Losing key status closes it (another app or window comes forward) …
        let grace = toolcrab_platform::focus_loss_grace();
        let focus_loss = Rc::new(RefCell::new(FocusLoss::default()));
        let activation = cx.observe_window_activation(window, move |_, window, cx| {
            if window.is_window_active() {
                focus_loss.borrow_mut().regained();
                return;
            }
            if grace.is_zero() {
                window.remove_window();
                return;
            }
            let token = focus_loss.borrow_mut().lost();
            let focus_loss = focus_loss.clone();
            let handle = window.window_handle();
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(grace).await;
                if focus_loss.borrow().still_lost(token) {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                }
            })
            .detach();
        });
        // … and so does any press outside it: a click in the menu bar takes no key status.
        let (sender, mut presses) = mpsc::unbounded::<PointerEvent>();
        let watch = toolcrab_platform::capabilities()
            .global_pointer
            .usable()
            .then(|| {
                toolcrab_platform::watch_pointer(Box::new(move |event| {
                    // The icon's frame can be read only on the main thread, so the task decides.
                    if event_closes(event, panel, None) {
                        let _ = sender.unbounded_send(event);
                    }
                }))
                .map_err(|error| log::warn!("the {name} cannot watch clicks: {error:#}"))
                .ok()
            })
            .flatten();
        let handle = window.window_handle();
        let close_on_press = cx.spawn(async move |_, cx| {
            let closes = |event| {
                let now = cx.update(|cx| opener_now(cx));
                event_closes(event, panel, opener_frame(now, opener))
            };
            if closing_press(&mut presses, closes).await {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
        });
        Self {
            _activation: activation,
            _presses: watch,
            _close_on_press: close_on_press,
        }
    }
}

/// A panel's focus losses, so a close delayed by the focus-loss grace acts only if focus
/// stayed away since the loss that started it.
#[derive(Debug, Default)]
struct FocusLoss {
    /// Counts losses; a token is the count when its loss began.
    losses: u64,
    lost: bool,
}

impl FocusLoss {
    /// Focus went away: the token for this loss.
    fn lost(&mut self) -> u64 {
        self.losses += 1;
        self.lost = true;
        self.losses
    }

    fn regained(&mut self) {
        self.lost = false;
    }

    /// Whether focus has been away without a break since the loss `token` came from.
    fn still_lost(&self, token: u64) -> bool {
        self.lost && self.losses == token
    }
}

/// Waits for the first of `presses` that `closes` the panel; false when they end without one.
async fn closing_press(
    presses: &mut mpsc::UnboundedReceiver<PointerEvent>,
    mut closes: impl FnMut(PointerEvent) -> bool,
) -> bool {
    while let Some(event) = presses.next().await {
        if closes(event) {
            return true;
        }
    }
    false
}

/// The opener's frame at a press: where it is `now`, else where it was `at_open`.
fn opener_frame(now: Option<ScreenRect>, at_open: Option<ScreenRect>) -> Option<ScreenRect> {
    now.or(at_open)
}

/// Whether `event` is a press that closes the panel: both where it happened and where the
/// pointer was before it are off the panel and its opener (`press_closes`). A polled watch sees
/// a press late, so either point alone may be past an edge the press never crossed: a quick move
/// in then a click, or a slider knob dragged out.
fn event_closes(event: PointerEvent, panel: ScreenRect, opener: Option<ScreenRect>) -> bool {
    match event {
        PointerEvent::Down { at, from } => {
            press_closes(at.0, at.1, panel, opener) && press_closes(from.0, from.1, panel, opener)
        }
        PointerEvent::Moved(..) | PointerEvent::Up(..) => false,
    }
}

/// Whether a mouse press at `(x, y)` (top-left screen points) closes the panel: anywhere off
/// both its frame `panel` and the frame `opener` of the icon that opened it (`None`: no icon was
/// clicked, as a fallback anchor is no icon), edges counting as on them. A press on the icon is
/// left to the icon, whose click toggles the panel once.
pub(crate) fn press_closes(x: f64, y: f64, panel: ScreenRect, opener: Option<ScreenRect>) -> bool {
    let on = |r: ScreenRect| x >= r.x && x <= r.x + r.width && y >= r.y && y <= r.y + r.height;
    !on(panel) && !opener.is_some_and(on)
}
