//! When choosing an entry in the popover also pastes it. Pure rules; the caller passes the
//! permission, the pasteboard change counts, whether Toolcrab is the active app and how long it
//! has waited for the focus to leave it.

use std::time::Duration;

use toolcrab_platform::{Capabilities, Capability};
use toolcrab_ui::t;

/// How long after the popover closes the ⌘V is sent. The popover never activates Toolcrab, but
/// it holds keyboard focus while open; the window server needs a moment after it closes to give
/// focus back to the active app, or the keys would reach no one.
pub const PASTE_DELAY: Duration = Duration::from_millis(80);

/// Whether choosing an entry is to paste it: `[clipboard] paste_on_select` is on and the
/// session offers sending the paste keys (`synthetic_paste`); else it only copies.
pub fn wants_paste(paste_on_select: bool, capabilities: &Capabilities) -> bool {
    paste_on_select && capabilities.offers(Some(Capability::SyntheticPaste))
}

/// Paste only when the user wants it and the system allows posting keys.
pub fn effective_paste(paste_on_select: bool, accessibility_granted: bool) -> bool {
    paste_on_select && accessibility_granted
}

/// How often, after `PASTE_DELAY`, the focus is checked while Toolcrab still has it.
pub const FOCUS_POLL: Duration = Duration::from_millis(20);
/// How long after `PASTE_DELAY` the focus may take to leave Toolcrab (a compositor that hands
/// it back late); still with Toolcrab then, the entry is only copied.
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

/// The next step: paste once the pasteboard changed since before the copy (it holds the entry)
/// and Toolcrab is not the active app (the paste would land in its own window). Only a surface
/// that `closed` hands the focus back, so only then is it waited for, up to `FOCUS_WAIT`; a
/// surface that stays open is checked once, as the user may switch to another app meanwhile.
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

/// The row's tooltip: what a click (or ↩) does.
pub fn row_tooltip(paste: bool) -> String {
    if paste {
        t!("clipboard.entry.click_paste")
    } else {
        t!("clipboard.entry.click_copy")
    }
}

/// The tooltip of the "without formatting" button (⇧-click and ⇧↩ do the same).
pub fn plain_tooltip(paste: bool) -> String {
    if paste {
        t!("clipboard.entry.paste_plain")
    } else {
        t!("clipboard.entry.copy_plain")
    }
}

/// Only an entry that has formatting offers the "without formatting" button; for the others a
/// plain choose would be the normal one.
pub fn shows_plain_button(has_rich: bool) -> bool {
    has_rich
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
    fn the_plain_button_shows_only_with_formatting_and_names_the_shift_key() {
        assert!(shows_plain_button(true));
        assert!(!shows_plain_button(false));
        assert_eq!(plain_tooltip(true), "Paste without formatting (⇧↩)");
        assert_eq!(plain_tooltip(false), "Copy without formatting (⇧↩)");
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
    fn row_tooltip_names_what_a_click_does() {
        assert_eq!(row_tooltip(true), "Click to paste (↩)");
        assert_eq!(row_tooltip(false), "Click to copy (↩)");
    }

    #[test]
    fn the_delay_is_short_enough_to_feel_immediate() {
        assert!(PASTE_DELAY >= Duration::from_millis(20));
        assert!(PASTE_DELAY <= Duration::from_millis(200));
    }
}
