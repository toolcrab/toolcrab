//! When a panel window that takes the keyboard closes by itself: it lost focus, or a press
//! landed outside it. Esc is the panel's own key binding.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Context, Subscription, Task, WeakEntity,
    Window,
};
use toolcrab_launcher::ui::contract;
use toolcrab_platform::{AppId, PointerEvent, PointerWatch, ScreenRect};
use toolcrab_ui::Section;

#[cfg(test)]
mod tests;

/// How often a panel that lost the keyboard to the system's question looks whether it is answered.
const LOOK_AROUND: Duration = Duration::from_millis(100);
/// How many looks in a row must find no question before the panel takes the keyboard back: the next
/// folder's question can come right after the last one's.
const CALM_LOOKS: u32 = 2;
/// After how many such looks a panel still without the keyboard closes.
const LAST_LOOK: u32 = 10;

/// What a panel tells its [`ClosingWatch`].
pub(crate) struct PanelRules<V> {
    /// The frame of the icon whose own click toggles the panel, read at each press, since the icon
    /// can move while the panel is open; `None` where it is not known.
    opener_now: fn(&App) -> Option<ScreenRect>,
    /// While true nothing closes the panel but the user's Esc and the panel itself.
    holds: fn(&App) -> bool,
    /// Whether `holds` became false last by its age alone, without an act of the user.
    ended_by_age: fn(&App) -> bool,
    /// Told before the watch removes the window.
    leaving: fn(&V, &mut App),
    /// The app in front. Not called on the main thread before `holds` was true.
    front: fn() -> Option<AppId>,
}

impl<V> Clone for PanelRules<V> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<V> Copy for PanelRules<V> {}

impl<V: 'static> PanelRules<V> {
    /// The rules of a panel with sections: it stays while the system may be asking about a folder,
    /// because the question takes the keyboard and its buttons are outside the panel.
    pub(crate) fn new(
        opener_now: fn(&App) -> Option<ScreenRect>,
        leaving: fn(&V, &mut App),
    ) -> Self {
        Self {
            opener_now,
            holds: contract::may_be_asking,
            ended_by_age: contract::question_ended_by_age,
            leaving,
            front: toolcrab_platform::frontmost_app,
        }
    }
}

/// [`PanelRules::leaving`] of a panel that shows `section`.
pub(crate) fn keep_search(section: Option<&Section>, cx: &mut App) {
    if let Some(section) = section {
        contract::keep_search_of(&section.view, cx);
    }
}

/// Removes a panel's window once it loses focus or a press lands outside it, unless its rules hold
/// it. The panel's view keeps it: dropping it stops the watching.
pub(crate) struct ClosingWatch {
    _activation: Subscription,
    _presses: Option<Box<dyn PointerWatch>>,
    _close_on_press: Task<()>,
}

impl ClosingWatch {
    /// Watches `window`, whose frame is `panel` (global points) for as long as it is open.
    /// `opener` is the frame of the icon whose own click toggles the panel, as the panel opened
    /// (`None`: no icon opened it). `name` is what the log calls the panel.
    pub(crate) fn new<V: 'static>(
        name: &'static str,
        panel: ScreenRect,
        opener: Option<ScreenRect>,
        rules: PanelRules<V>,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Self {
        let (sender, presses) = mpsc::unbounded::<PointerEvent>();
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
        Self {
            _presses: watch,
            ..Self::following(presses, panel, opener, rules, window, cx)
        }
    }

    /// [`Self::new`] with the pointer's events from `presses`.
    fn following<V: 'static>(
        mut presses: mpsc::UnboundedReceiver<PointerEvent>,
        panel: ScreenRect,
        opener: Option<ScreenRect>,
        rules: PanelRules<V>,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Self {
        let front_at_open: Rc<RefCell<Option<AppId>>> = Rc::default();
        let front = cx.background_spawn(async move { (rules.front)() });
        cx.spawn({
            let front_at_open = front_at_open.clone();
            async move |_, _| *front_at_open.borrow_mut() = front.await
        })
        .detach();
        let awaits_answer = Rc::new(Cell::new(false));
        // Losing key status closes it (another app or window comes forward) …
        let grace = toolcrab_platform::focus_loss_grace();
        let focus_loss = Rc::new(RefCell::new(FocusLoss::default()));
        let activation = cx.observe_window_activation(window, move |view, window, cx| {
            if window.is_window_active() {
                focus_loss.borrow_mut().regained();
                return;
            }
            let handle = window.window_handle();
            if (rules.holds)(cx) {
                if !awaits_answer.replace(true) {
                    let (awaits_answer, front_at_open) =
                        (awaits_answer.clone(), front_at_open.clone());
                    cx.spawn(async move |view, cx| {
                        if !takes_keyboard_back(handle, rules, &front_at_open, cx).await {
                            remove(handle, &view, rules, cx);
                        }
                        awaits_answer.set(false);
                    })
                    .detach();
                }
                return;
            }
            if grace.is_zero() {
                (rules.leaving)(view, cx);
                window.remove_window();
                return;
            }
            let token = focus_loss.borrow_mut().lost();
            let focus_loss = focus_loss.clone();
            cx.spawn(async move |view, cx| {
                cx.background_executor().timer(grace).await;
                if focus_loss.borrow().still_lost(token) && !cx.update(|cx| (rules.holds)(cx)) {
                    remove(handle, &view, rules, cx);
                }
            })
            .detach();
        });
        // … and so does any press outside it: a click in the menu bar takes no key status.
        let handle = window.window_handle();
        let close_on_press = cx.spawn(async move |view, cx| {
            let closes = |event| {
                let (now, holds) = cx.update(|cx| ((rules.opener_now)(cx), (rules.holds)(cx)));
                !holds && event_closes(event, panel, opener_frame(now, opener))
            };
            if closing_press(&mut presses, closes).await {
                remove(handle, &view, rules, cx);
            }
        });
        Self {
            _activation: activation,
            _presses: None,
            _close_on_press: close_on_press,
        }
    }
}

fn remove<V: 'static>(
    handle: AnyWindowHandle,
    view: &WeakEntity<V>,
    rules: PanelRules<V>,
    cx: &mut AsyncApp,
) {
    let _ = handle.update(cx, |_, window, cx| {
        let _ = view.update(cx, |view, cx| (rules.leaving)(view, cx));
        window.remove_window();
    });
}

/// Waits until nothing holds the panel any more and gives it the keyboard once, if it is without it
/// and the app in front is the one from when the panel opened: the user did not go elsewhere.
/// False when the panel is to close, as it stays without the keyboard: it has no focus left to
/// lose, and Esc does not reach it. A hold that ended by its age gives nothing back, since the user
/// may be typing in the app in front.
///
/// It looks again and again and follows no signal, because a hold also ends by its age alone.
async fn takes_keyboard_back<V: 'static>(
    handle: AnyWindowHandle,
    rules: PanelRules<V>,
    front_at_open: &RefCell<Option<AppId>>,
    cx: &mut AsyncApp,
) -> bool {
    let mut calm = 0;
    let mut is_given = false;
    loop {
        cx.background_executor().timer(LOOK_AROUND).await;
        let has_keyboard = handle.update(cx, |_, window, cx| {
            if (rules.holds)(cx) {
                (calm, is_given) = (0, false);
                return None;
            }
            calm += 1;
            if window.is_window_active() {
                return Some(true);
            }
            if (rules.ended_by_age)(cx) || calm > LAST_LOOK {
                return Some(false);
            }
            if !is_given && calm >= CALM_LOOKS && (rules.front)() == *front_at_open.borrow() {
                // As at the opening: a panel takes the keyboard without making its app active.
                window.activate_window();
                is_given = true;
            }
            None
        });
        match has_keyboard {
            Ok(None) => {}
            Ok(Some(has_keyboard)) => return has_keyboard,
            // The window is closed.
            Err(_) => return true,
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
