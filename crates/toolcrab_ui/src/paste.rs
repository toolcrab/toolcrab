//! Pasting what a feature just put on the pasteboard into the app the user works in: whether a
//! choice pastes at all, the pure rules of when to send the paste keys (`paste_step`) and the
//! task that follows them after a surface closed (`paste_after_close`).

use std::time::Duration;

use gpui::{App, Context, Window};
use toolcrab_platform::{Capabilities, Capability, PASTE_DELAY, Pasteboard};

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

/// What to do after waiting `waited` beyond `PASTE_DELAY`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteStep {
    Paste,
    /// Check again after `FOCUS_POLL`.
    Wait,
    /// Leave it copied.
    Skip,
}

/// The next step: paste once the pasteboard changed since before the copy (it holds the copied
/// content) and Toolcrab is not the active app (the paste would land in its own window). Only a
/// surface that `closed` hands the focus back, so only then is it waited for, up to
/// `FOCUS_WAIT`; a surface that stays open is checked once, as the user may switch to another
/// app meanwhile.
pub fn paste_step(
    count_before_copy: i64,
    count_now: i64,
    toolcrab_active: bool,
    closed: bool,
    waited: Duration,
) -> PasteStep {
    if count_now == count_before_copy {
        PasteStep::Skip
    } else if !toolcrab_active {
        PasteStep::Paste
    } else if !closed || waited >= FOCUS_WAIT {
        PasteStep::Skip
    } else {
        PasteStep::Wait
    }
}

/// Starts a task that, `PASTE_DELAY` after the caller's surface was closed (or left open), sends
/// the paste keys as `paste_step` decides: `count_before` is `pasteboard`'s change count before
/// the copy, `closes` whether the surface really closed and so hands the focus back. A failed
/// paste is reported in one line; `failed` then gets its error, so the caller can tell the user.
pub fn paste_after_close(
    pasteboard: Box<dyn Pasteboard>,
    count_before: i64,
    closes: bool,
    failed: impl FnOnce(&anyhow::Error) + 'static,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(PASTE_DELAY).await;
        let mut waited = Duration::ZERO;
        loop {
            let step = paste_step(
                count_before,
                pasteboard.change_count(),
                toolcrab_platform::this_app_is_active(),
                closes,
                waited,
            );
            match step {
                PasteStep::Paste => {
                    if let Err(error) = toolcrab_platform::paste_into_frontmost() {
                        log::error!("cannot paste: {error:#}");
                        failed(&error);
                    }
                    return;
                }
                PasteStep::Skip => return,
                PasteStep::Wait => {
                    cx.background_executor().timer(FOCUS_POLL).await;
                    waited += FOCUS_POLL;
                }
            }
        }
    })
    .detach();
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
    fn pastes_only_after_the_pasteboard_changed() {
        for closed in [true, false] {
            assert_eq!(
                paste_step(41, 42, false, closed, Duration::ZERO),
                PasteStep::Paste
            );
            assert_eq!(
                paste_step(42, 42, false, closed, Duration::ZERO),
                PasteStep::Skip,
                "the copy did not reach the pasteboard"
            );
            assert_eq!(
                paste_step(42, 42, true, closed, Duration::ZERO),
                PasteStep::Skip,
                "no waiting for a copy that failed"
            );
            assert_eq!(
                paste_step(42, 3, false, closed, Duration::ZERO),
                PasteStep::Paste,
                "a counter that went down also changed"
            );
        }
    }

    const JUST_BELOW: Duration = FOCUS_WAIT.saturating_sub(Duration::from_millis(1));

    #[test]
    fn pastes_as_soon_as_the_focus_left_toolcrab() {
        for closed in [true, false] {
            assert_eq!(
                paste_step(41, 42, false, closed, Duration::ZERO),
                PasteStep::Paste,
                "at once when the focus is already elsewhere (macOS)"
            );
            assert_eq!(
                paste_step(41, 42, false, closed, JUST_BELOW),
                PasteStep::Paste
            );
            assert_eq!(
                paste_step(41, 42, false, closed, FOCUS_WAIT),
                PasteStep::Paste
            );
            assert_eq!(
                paste_step(41, 42, false, closed, FOCUS_WAIT * 2),
                PasteStep::Paste,
                "the focus is checked before the time is"
            );
        }
    }

    #[test]
    fn a_closed_popover_waits_a_while_for_the_focus_and_never_pastes_into_toolcrab() {
        let step = |waited| paste_step(41, 42, true, true, waited);
        assert_eq!(step(Duration::ZERO), PasteStep::Wait);
        assert_eq!(step(FOCUS_POLL), PasteStep::Wait);
        assert_eq!(step(JUST_BELOW), PasteStep::Wait);
        assert_eq!(step(FOCUS_WAIT), PasteStep::Skip, "at the limit");
        assert_eq!(step(FOCUS_WAIT + FOCUS_POLL), PasteStep::Skip);
    }

    #[test]
    fn an_open_window_is_checked_once_and_never_waited_for() {
        let step = |waited| paste_step(41, 42, true, false, waited);
        assert_eq!(
            step(Duration::ZERO),
            PasteStep::Skip,
            "the user may switch to another app while the window stays"
        );
        assert_eq!(step(JUST_BELOW), PasteStep::Skip);
        assert_eq!(step(FOCUS_WAIT), PasteStep::Skip);
        assert_eq!(step(FOCUS_WAIT + FOCUS_POLL), PasteStep::Skip);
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
