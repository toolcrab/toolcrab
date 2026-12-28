//! Escape held from the platform while a floating panel wants it ([`EscapeHold`]), each press
//! handled on the main thread; any other platform watch held the same way, with what each of
//! its events carries ([`EscapeHold::with_payload`]).

use futures::StreamExt;
use futures::channel::mpsc::{self, UnboundedSender};
use gpui::App;
use toolcrab_platform::HotkeyRegistration;

/// Opens a watch that calls its callback at each event, with what the event carries, until the
/// result is dropped, such as [`toolcrab_platform::grab_escape`] or
/// [`toolcrab_platform::watch_escape`].
type Open<T> = Box<dyn Fn(Box<dyn Fn(T) + Send>) -> anyhow::Result<Box<dyn HotkeyRegistration>>>;

/// Escape, or another watch whose events carry a `T`, held while wanted ([`EscapeHold::set`]).
pub struct EscapeHold<T = ()> {
    open: Open<T>,
    /// The hold while there is one; dropping it lets the watch go.
    pub held: Option<Box<dyn HotkeyRegistration>>,
    presses: UnboundedSender<T>,
    /// Logged before the error when the watch cannot be held.
    failure: &'static str,
    /// A failure to hold the watch was logged; later ones are not.
    pub warned: bool,
}

impl EscapeHold {
    /// Unheld. Each press runs `on_press` on the main thread, a press queued before the hold was
    /// let go too; `failure` heads the warning when `open` fails.
    pub fn new(
        open: impl Fn(Box<dyn Fn() + Send>) -> anyhow::Result<Box<dyn HotkeyRegistration>> + 'static,
        failure: &'static str,
        on_press: impl Fn(&mut App) + 'static,
        cx: &mut App,
    ) -> Self {
        Self::with_payload(
            move |press: Box<dyn Fn(()) + Send>| open(Box::new(move || press(()))),
            failure,
            move |(), cx| on_press(cx),
            cx,
        )
    }
}

impl<T: Send + 'static> EscapeHold<T> {
    /// As [`EscapeHold::new`], for a watch whose events each carry a `T`, handed to `on_press`.
    pub fn with_payload(
        open: impl Fn(Box<dyn Fn(T) + Send>) -> anyhow::Result<Box<dyn HotkeyRegistration>> + 'static,
        failure: &'static str,
        on_press: impl Fn(T, &mut App) + 'static,
        cx: &mut App,
    ) -> Self {
        let (presses, mut pressed) = mpsc::unbounded();
        cx.spawn(async move |cx| {
            while let Some(payload) = pressed.next().await {
                cx.update(|cx| on_press(payload, cx));
            }
        })
        .detach();
        Self {
            open: Box::new(open),
            held: None,
            presses,
            failure,
            warned: false,
        }
    }

    /// Holds the watch while `wanted`, trying again at each call after a failure; lets it go the
    /// moment it is not.
    pub fn set(&mut self, wanted: bool) {
        if wanted == self.held.is_some() {
            return;
        }
        if !wanted {
            self.held = None;
            return;
        }
        let presses = self.presses.clone();
        match (self.open)(Box::new(move |payload| {
            let _ = presses.unbounded_send(payload);
        })) {
            Ok(held) => self.held = Some(held),
            Err(error) if !self.warned => {
                self.warned = true;
                log::warn!("{}: {error:#}", self.failure);
            }
            Err(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use super::*;

    type Press = Box<dyn Fn() + Send>;

    struct Fake(Rc<Cell<usize>>);

    impl HotkeyRegistration for Fake {}

    impl Drop for Fake {
        fn drop(&mut self) {
            self.0.set(self.0.get() - 1);
        }
    }

    #[gpui::test]
    fn escape_is_held_once_while_wanted_and_each_press_is_handled(cx: &mut gpui::TestAppContext) {
        let live = Rc::new(Cell::new(0));
        let fails = Rc::new(Cell::new(true));
        let tries = Rc::new(Cell::new(0));
        let callbacks: Rc<RefCell<Vec<Press>>> = Rc::default();
        let handled = Rc::new(Cell::new(0));
        let mut hold = cx.update(|cx| {
            let (live, fails, tries) = (live.clone(), fails.clone(), tries.clone());
            let (callbacks, handled) = (callbacks.clone(), handled.clone());
            EscapeHold::new(
                move |press| {
                    tries.set(tries.get() + 1);
                    if fails.get() {
                        anyhow::bail!("taken by another app");
                    }
                    live.set(live.get() + 1);
                    callbacks.borrow_mut().push(press);
                    Ok(Box::new(Fake(live.clone())))
                },
                "Escape cannot reach the test",
                move |_| handled.set(handled.get() + 1),
                cx,
            )
        });
        hold.set(false);
        assert_eq!(tries.get(), 0, "not wanted: not opened");
        hold.set(true);
        hold.set(true);
        assert!(hold.warned && hold.held.is_none(), "a failure is logged");
        assert_eq!(tries.get(), 2, "and tried again while wanted");
        fails.set(false);
        for _ in 0..3 {
            hold.set(true);
        }
        assert_eq!((tries.get(), live.get()), (3, 1), "held once");
        callbacks.borrow().iter().for_each(|press| press());
        cx.run_until_parked();
        assert_eq!(handled.get(), 1, "a press is handled");
        hold.set(false);
        assert_eq!(live.get(), 0, "let go");
    }
}
