//! Which of this app's windows hold the focus, as the UI toolkit reports it: what
//! `this_app_is_active` answers where no other app's window can be asked about (native Wayland).

use std::collections::BTreeSet;
use std::sync::Mutex;

/// The focused windows, by id.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Focused(BTreeSet<u64>);

impl Focused {
    pub const fn new() -> Self {
        Self(BTreeSet::new())
    }

    /// `window` gained the focus, or lost it or closed (`active` false).
    pub fn set(&mut self, window: u64, active: bool) {
        if active {
            self.0.insert(window);
        } else {
            self.0.remove(&window);
        }
    }

    /// One of the windows holds the focus.
    pub fn any(&self) -> bool {
        !self.0.is_empty()
    }
}

static FOCUSED: Mutex<Focused> = Mutex::new(Focused::new());

pub(crate) fn note(window: u64, active: bool) {
    FOCUSED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .set(window, active);
}

#[cfg(target_os = "linux")]
pub(crate) fn any_focused() -> bool {
    FOCUSED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .any()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_is_active_while_any_of_its_windows_holds_the_focus() {
        let mut focused = Focused::new();
        assert!(!focused.any(), "none at start");
        focused.set(1, true);
        assert!(focused.any());
        // The focus moves from window 1 to 2, the gain told before the loss.
        focused.set(2, true);
        focused.set(1, false);
        assert!(focused.any(), "window 2 still has it");
        focused.set(1, false);
        assert!(focused.any(), "a second loss of 1 changes nothing");
        focused.set(2, true);
        focused.set(2, false);
        assert!(!focused.any(), "a repeated gain is one window");
        focused.set(7, false);
        assert!(!focused.any(), "an unknown window closing");
    }

    #[test]
    fn a_window_closed_while_focused_no_longer_counts() {
        let mut focused = Focused::new();
        focused.set(3, true);
        focused.set(3, false);
        assert_eq!(focused, Focused::new());
    }
}
