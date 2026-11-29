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

/// The permissions being watched, each with what it read at its request and how long ago that
/// was; one poll serves them all, so a request for one never ends another's watch.
#[derive(Default)]
struct Watches {
    watched: Vec<Watched>,
    poll: Option<Task<()>>,
}

impl Global for Watches {}

#[derive(Clone, Copy)]
struct Watched {
    read: fn() -> Permission,
    before: Permission,
    waited: Duration,
}

/// Runs `ask` (the platform's request: a prompt, else the permission's settings pane), then
/// `watch`es `read`.
pub fn request(ask: fn() -> bool, read: fn() -> Permission, cx: &mut App) {
    ask();
    watch(read, cx);
}

/// Redraws every window each `POLL` until `read` differs from what it reads now (granted,
/// refused, switched on), or for `POLL_FOR`. For a button that leads to the system's settings
/// without a request of its own. Other permissions' watches go on.
pub fn watch(read: fn() -> Permission, cx: &mut App) {
    let watches = cx.default_global::<Watches>();
    add(&mut watches.watched, read, read());
    if watches.poll.is_some() {
        return;
    }
    let poll = cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(POLL).await;
            let done = cx.update(|cx| {
                let watches = cx.global_mut::<Watches>();
                tick(&mut watches.watched, POLL);
                let done = watches.watched.is_empty();
                if done {
                    watches.poll = None;
                }
                cx.refresh_windows();
                done
            });
            if done {
                return;
            }
        }
    });
    cx.global_mut::<Watches>().poll = Some(poll);
}

/// Starts watching `read` from `before`; a permission already watched starts over.
fn add(watched: &mut Vec<Watched>, read: fn() -> Permission, before: Permission) {
    watched.retain(|entry| !std::ptr::fn_addr_eq(entry.read, read));
    watched.push(Watched {
        read,
        before,
        waited: Duration::ZERO,
    });
}

/// Reads each watched permission `step` later and drops the ones that changed or timed out.
fn tick(watched: &mut Vec<Watched>, step: Duration) {
    watched.retain_mut(|entry| {
        entry.waited += step;
        keeps_watching(entry.before, (entry.read)(), entry.waited)
    });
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

    use std::sync::atomic::{AtomicU8, Ordering};

    static MIC: AtomicU8 = AtomicU8::new(0);
    static ACCESSIBILITY: AtomicU8 = AtomicU8::new(0);

    fn state(cell: &AtomicU8) -> Permission {
        match cell.load(Ordering::SeqCst) {
            0 => ASKABLE,
            _ => Permission::Granted,
        }
    }
    fn mic() -> Permission {
        state(&MIC)
    }
    fn accessibility() -> Permission {
        state(&ACCESSIBILITY)
    }

    #[test]
    fn a_request_for_another_permission_keeps_the_first_watch() {
        let mut watched = Vec::new();
        add(&mut watched, mic, mic());
        tick(&mut watched, POLL);
        add(&mut watched, accessibility, accessibility());
        assert_eq!(watched.len(), 2, "the microphone's watch goes on");
        MIC.store(1, Ordering::SeqCst);
        tick(&mut watched, POLL);
        assert_eq!(watched.len(), 1, "the granted microphone is done");
        assert!(std::ptr::fn_addr_eq(
            watched[0].read,
            accessibility as fn() -> Permission
        ));
        ACCESSIBILITY.store(1, Ordering::SeqCst);
        tick(&mut watched, POLL);
        assert!(watched.is_empty(), "nothing left: the poll ends");
    }

    #[test]
    fn asking_again_for_a_watched_permission_starts_its_watch_over() {
        fn never() -> Permission {
            BLOCKED
        }
        let mut watched = Vec::new();
        add(&mut watched, never, never());
        tick(&mut watched, POLL_FOR - POLL);
        add(&mut watched, never, never());
        assert_eq!(watched.len(), 1, "one watch per permission");
        tick(&mut watched, POLL);
        assert_eq!(watched.len(), 1, "a fresh minute");
        tick(&mut watched, POLL_FOR);
        assert!(watched.is_empty(), "timed out");
    }
}
