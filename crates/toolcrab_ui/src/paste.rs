//! Pasting into the app the user works in: whether a
//! choice pastes at all, the wait for the focus to leave Toolcrab after a surface closed
//! (`focus_step`, `after_focus_left`) and the paste that follows it: of a copy just made
//! (`paste_after_close`) or of the clipboard as it is into the app that was in front
//! (`paste_into_app`).

use std::time::Duration;

use gpui::{App, Context, Window};
use toolcrab_platform::{Capabilities, Capability, PASTE_DELAY, Pasteboard, Pid};

/// Tells the platform whenever `window`, one of this app's that can take the keyboard, gains or
/// loses the focus (`note_window_focus`). Once per window, as it opens.
pub fn report_focus<T: 'static>(window: &mut Window, cx: &mut Context<T>) {
    let id = window.window_handle().window_id().as_u64();
    toolcrab_platform::note_window_focus(id, window.is_window_active());
    cx.observe_window_activation(window, move |_, window, _| {
        toolcrab_platform::note_window_focus(id, window.is_window_active());
    })
    .detach();
}

/// Tells the platform that a closed window no longer holds the focus (`report_focus`). Once at
/// start.
pub fn report_closed_windows(cx: &App) {
    cx.on_window_closed(|_, window| toolcrab_platform::note_window_focus(window.as_u64(), false))
        .detach();
}

/// Whether a choice is to paste: the caller's setting `wanted` is on and the session offers
/// sending the paste keys (`synthetic_paste`); else it only copies.
pub fn wants_paste(wanted: bool, capabilities: &Capabilities) -> bool {
    wanted && capabilities.offers(Some(Capability::SyntheticPaste))
}

/// Paste only when the user wants it and the system allows posting keys.
pub fn effective_paste(wanted: bool, accessibility_granted: bool) -> bool {
    wanted && accessibility_granted
}

/// How often, after `PASTE_DELAY`, the focus is checked while Toolcrab still has it.
pub const FOCUS_POLL: Duration = Duration::from_millis(20);
/// How long after `PASTE_DELAY` the focus may take to leave Toolcrab (a compositor that hands
/// it back late); still with Toolcrab then, the content is only copied.
pub const FOCUS_WAIT: Duration = Duration::from_millis(400);

/// What to do after waiting `waited` beyond `PASTE_DELAY` for the focus to leave Toolcrab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusStep {
    Left,
    /// Check again after `FOCUS_POLL`.
    Wait,
    Stayed,
}

/// The next step while Toolcrab is the active app (`toolcrab_active`) or not. Only a surface
/// that `closed` hands the focus back, so only then is it waited for, up to `FOCUS_WAIT`; a
/// surface that stays open is checked once, as the user may switch to another app meanwhile.
pub fn focus_step(toolcrab_active: bool, closed: bool, waited: Duration) -> FocusStep {
    if !toolcrab_active {
        FocusStep::Left
    } else if !closed || waited >= FOCUS_WAIT {
        FocusStep::Stayed
    } else {
        FocusStep::Wait
    }
}

/// Starts a task that, `PASTE_DELAY` after the caller's surface was closed (`closed`) or left
/// open, waits as `focus_step` decides and then calls `then` with whether the focus left
/// Toolcrab (`is_active`: whether Toolcrab is the active app, `this_app_is_active` outside tests).
pub fn after_focus_left(
    closed: bool,
    is_active: fn() -> bool,
    cx: &mut App,
    then: impl FnOnce(bool, &mut App) + 'static,
) {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(PASTE_DELAY).await;
        let mut waited = Duration::ZERO;
        let left = loop {
            match focus_step(is_active(), closed, waited) {
                FocusStep::Left => break true,
                FocusStep::Stayed => break false,
                FocusStep::Wait => {
                    cx.background_executor().timer(FOCUS_POLL).await;
                    waited += FOCUS_POLL;
                }
            }
        };
        cx.update(|cx| then(left, cx));
    })
    .detach();
}

/// Sends the paste keys once the focus left Toolcrab (`after_focus_left`), and only when
/// `pasteboard` changed since `count_before`, its change count before the copy (else the copy
/// failed); `closes` whether the surface really closed. A failed paste is reported in one line;
/// `failed` then gets its error, so the caller can tell the user.
pub fn paste_after_close(
    pasteboard: Box<dyn Pasteboard>,
    count_before: i64,
    closes: bool,
    failed: impl FnOnce(&anyhow::Error) + 'static,
    cx: &mut App,
) {
    paste_once_left(
        closes,
        move || pasteboard.change_count() != count_before,
        failed,
        cx,
    );
}

/// Pastes the clipboard as it is into the app `shown_for`, the one in front when the caller's
/// surface showed, once the focus left Toolcrab (`after_focus_left`) and only while that app
/// is still in front (`front`, read then; `pastes_into`); else nothing but a debug line.
/// `closes` and `failed` as for `paste_after_close`.
pub fn paste_into_app(
    shown_for: Option<Pid>,
    front: impl FnOnce() -> Option<Pid> + 'static,
    closes: bool,
    failed: impl FnOnce(&anyhow::Error) + 'static,
    cx: &mut App,
) {
    let still_in_front = move || {
        let front = front();
        let pastes = pastes_into(shown_for, front);
        if !pastes {
            log::debug!("paste: not pasted, the app in front is {front:?} (was {shown_for:?})");
        }
        pastes
    };
    paste_once_left(closes, still_in_front, failed, cx);
}

/// Whether a paste meant for the app `shown_for` goes to the app in front now (`front`): the
/// same app, both known.
pub fn pastes_into(shown_for: Option<Pid>, front: Option<Pid>) -> bool {
    shown_for.is_some() && shown_for == front
}

/// Once the focus left Toolcrab (`after_focus_left`) and `may_paste` allows it then, sends the
/// paste keys; a failure is logged in one line and handed to `failed`.
fn paste_once_left(
    closes: bool,
    may_paste: impl FnOnce() -> bool + 'static,
    failed: impl FnOnce(&anyhow::Error) + 'static,
    cx: &mut App,
) {
    after_focus_left(
        closes,
        toolcrab_platform::this_app_is_active,
        cx,
        move |left, _| {
            if !left || !may_paste() {
                return;
            }
            if let Err(error) = toolcrab_platform::paste_into_frontmost() {
                log::error!("cannot paste: {error:#}");
                failed(&error);
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choosing_pastes_only_where_the_paste_keys_can_be_sent() {
        use toolcrab_platform::Support;
        let without = Capabilities::ALL.with(Capability::SyntheticPaste, Support::Absent);
        let limited =
            Capabilities::NONE.with(Capability::SyntheticPaste, Support::Limited("platform.x"));
        assert!(wants_paste(true, &Capabilities::ALL));
        assert!(wants_paste(true, &limited), "a limit still pastes");
        assert!(!wants_paste(true, &without));
        assert!(!wants_paste(true, &Capabilities::NONE));
        for capabilities in [Capabilities::ALL, without, limited] {
            assert!(
                !wants_paste(false, &capabilities),
                "the setting off never pastes"
            );
        }
    }

    #[test]
    fn effective_paste_needs_both_the_setting_and_the_permission() {
        assert!(effective_paste(true, true));
        assert!(!effective_paste(true, false), "no permission: copy only");
        assert!(!effective_paste(false, true), "switched off");
        assert!(!effective_paste(false, false));
    }

    #[test]
    fn the_clipboard_is_pasted_only_into_the_app_still_in_front() {
        let (shown_for, other) = (Some(Pid(42)), Some(Pid(7)));
        assert!(pastes_into(shown_for, shown_for));
        assert!(
            !pastes_into(shown_for, other),
            "another app came to the front"
        );
        assert!(
            !pastes_into(shown_for, None),
            "the app in front is not known"
        );
        assert!(!pastes_into(None, other), "not known where it showed");
        assert!(!pastes_into(None, None));
    }

    const JUST_BELOW: Duration = FOCUS_WAIT.saturating_sub(Duration::from_millis(1));

    #[test]
    fn the_focus_counts_as_left_as_soon_as_toolcrab_lost_it() {
        for closed in [true, false] {
            for waited in [Duration::ZERO, JUST_BELOW, FOCUS_WAIT, FOCUS_WAIT * 2] {
                assert_eq!(
                    focus_step(false, closed, waited),
                    FocusStep::Left,
                    "the focus is checked before the time is ({closed}, {waited:?})"
                );
            }
        }
    }

    #[test]
    fn a_closed_surface_waits_a_while_for_the_focus() {
        let step = |waited| focus_step(true, true, waited);
        assert_eq!(step(Duration::ZERO), FocusStep::Wait);
        assert_eq!(step(FOCUS_POLL), FocusStep::Wait);
        assert_eq!(step(JUST_BELOW), FocusStep::Wait);
        assert_eq!(step(FOCUS_WAIT), FocusStep::Stayed, "at the limit");
        assert_eq!(step(FOCUS_WAIT + FOCUS_POLL), FocusStep::Stayed);
    }

    #[test]
    fn an_open_surface_is_checked_once_and_never_waited_for() {
        let step = |waited| focus_step(true, false, waited);
        assert_eq!(
            step(Duration::ZERO),
            FocusStep::Stayed,
            "the user may switch to another app while the window stays"
        );
        assert_eq!(step(JUST_BELOW), FocusStep::Stayed);
        assert_eq!(step(FOCUS_WAIT), FocusStep::Stayed);
        assert_eq!(step(FOCUS_WAIT + FOCUS_POLL), FocusStep::Stayed);
    }

    mod waiting {
        use std::cell::Cell;

        use gpui::TestAppContext;

        use super::*;

        thread_local! {
            static CHECKS: Cell<u32> = const { Cell::new(0) };
            static ACTIVE_FOR: Cell<u32> = const { Cell::new(0) };
            static LEFT: Cell<Option<bool>> = const { Cell::new(None) };
        }

        /// Toolcrab keeps the focus for its first `ACTIVE_FOR` checks.
        fn active() -> bool {
            let checks = CHECKS.with(|checks| {
                checks.set(checks.get() + 1);
                checks.get()
            });
            checks <= ACTIVE_FOR.with(Cell::get)
        }

        fn checks() -> u32 {
            CHECKS.with(Cell::get)
        }

        fn wait(closed: bool, active_for: u32, cx: &mut TestAppContext) {
            CHECKS.with(|checks| checks.set(0));
            ACTIVE_FOR.with(|limit| limit.set(active_for));
            LEFT.with(|left| left.set(None));
            cx.update(|cx| {
                after_focus_left(closed, active, cx, |left, _| {
                    LEFT.with(|cell| {
                        assert_eq!(cell.get(), None, "told once");
                        cell.set(Some(left));
                    })
                })
            });
        }

        fn after(elapsed: Duration, cx: &mut TestAppContext) -> Option<bool> {
            cx.executor().advance_clock(elapsed);
            cx.run_until_parked();
            LEFT.with(Cell::get)
        }

        #[gpui::test]
        fn nothing_is_checked_before_the_delay(cx: &mut TestAppContext) {
            wait(true, 0, cx);
            assert_eq!(after(PASTE_DELAY - Duration::from_millis(1), cx), None);
            assert_eq!(checks(), 0);
            assert_eq!(after(Duration::from_millis(1), cx), Some(true), "at once");
            assert_eq!(checks(), 1);
        }

        #[gpui::test]
        fn a_closed_surface_is_waited_for_poll_by_poll(cx: &mut TestAppContext) {
            wait(true, 2, cx);
            assert_eq!(after(PASTE_DELAY + FOCUS_POLL, cx), None, "still active");
            assert_eq!(after(FOCUS_POLL, cx), Some(true));
            assert_eq!(checks(), 3);
        }

        #[gpui::test]
        fn a_closed_surface_is_given_up_at_the_limit(cx: &mut TestAppContext) {
            wait(true, u32::MAX, cx);
            assert_eq!(after(PASTE_DELAY + FOCUS_WAIT - FOCUS_POLL, cx), None);
            assert_eq!(after(FOCUS_POLL, cx), Some(false));
            let given_up = checks();
            assert_eq!(after(FOCUS_WAIT, cx), Some(false));
            assert_eq!(checks(), given_up, "no check after giving up");
        }

        #[gpui::test]
        fn an_open_surface_is_checked_once(cx: &mut TestAppContext) {
            wait(false, u32::MAX, cx);
            assert_eq!(after(PASTE_DELAY, cx), Some(false));
            assert_eq!(after(FOCUS_WAIT, cx), Some(false));
            assert_eq!(checks(), 1);
            wait(false, 0, cx);
            assert_eq!(after(PASTE_DELAY, cx), Some(true), "the user switched");
        }
    }

    #[test]
    fn the_focus_wait_is_a_few_polls_and_short() {
        assert!(FOCUS_POLL < FOCUS_WAIT);
        assert!(FOCUS_WAIT.as_millis() / FOCUS_POLL.as_millis() >= 5);
        assert!(PASTE_DELAY + FOCUS_WAIT <= Duration::from_millis(600));
    }

    #[test]
    fn the_delay_is_short_enough_to_feel_immediate() {
        assert!(PASTE_DELAY >= Duration::from_millis(20));
        assert!(PASTE_DELAY <= Duration::from_millis(200));
    }
}
