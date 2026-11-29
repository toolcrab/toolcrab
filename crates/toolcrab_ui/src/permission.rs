//! Asking the system for a permission from a button, and redrawing every window until its
//! answer shows: the user answers in the system's prompt or settings, which tell the app
//! nothing.

use std::time::Duration;

use gpui::{App, Global, Task};
use toolcrab_platform::Permission;

/// How often the permission is read again after a request.
pub const POLL: Duration = Duration::from_millis(500);
/// How long after a request it is read again.
pub const POLL_FOR: Duration = Duration::from_secs(60);

/// The one watch running; a new one replaces it.
struct Watch {
    _task: Task<()>,
}

impl Global for Watch {}

/// Runs `ask` (the platform's request: a prompt, else the permission's settings pane), then
/// `watch`es `read`.
pub fn request(ask: fn() -> bool, read: fn() -> Permission, cx: &mut App) {
    ask();
    watch(read, cx);
}

/// Redraws every window each `POLL` until `read` differs from what it reads now (granted,
/// refused, switched on), or for `POLL_FOR`. For a button that leads to the system's settings
/// without a request of its own.
pub fn watch(read: fn() -> Permission, cx: &mut App) {
    let before = read();
    let task = cx.spawn(async move |cx| {
        let mut waited = Duration::ZERO;
        loop {
            cx.background_executor().timer(POLL).await;
            waited += POLL;
            let now = read();
            cx.update(|cx| cx.refresh_windows());
            if !keeps_watching(before, now, waited) {
                return;
            }
        }
    });
    cx.set_global(Watch { _task: task });
}

/// Whether a watch of a permission that read `before` at the request goes on after reading
/// `now`, `waited` after the request.
fn keeps_watching(before: Permission, now: Permission, waited: Duration) -> bool {
    now == before && waited < POLL_FOR
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASKABLE: Permission = Permission::Missing { can_request: true };
    const BLOCKED: Permission = Permission::Missing { can_request: false };

    #[test]
    fn a_watch_goes_on_while_nothing_changed_and_stops_at_its_limit() {
        for state in [ASKABLE, BLOCKED, Permission::Granted] {
            assert!(keeps_watching(state, state, POLL));
            assert!(keeps_watching(state, state, POLL_FOR - POLL));
            assert!(!keeps_watching(state, state, POLL_FOR), "{state:?}");
            assert!(!keeps_watching(state, state, POLL_FOR + POLL));
        }
    }

    #[test]
    fn a_watch_stops_at_the_first_change() {
        let changes = [
            (
                ASKABLE,
                Permission::Granted,
                "allowed in the prompt or the pane",
            ),
            (ASKABLE, BLOCKED, "refused in the prompt"),
            (BLOCKED, Permission::Granted, "allowed in the settings"),
            (BLOCKED, Permission::NotNeeded, "a Windows switch turned on"),
            (Permission::Granted, BLOCKED, "revoked"),
        ];
        for (before, now, why) in changes {
            assert!(!keeps_watching(before, now, POLL), "{why}");
        }
    }
}
