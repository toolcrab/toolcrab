//! When choosing an entry in the popover also pastes it. Pure rules; the caller passes the
//! permission, the pasteboard change counts and whether Toolcrab is the active app.

use std::time::Duration;

use toolcrab_ui::t;

/// How long after the popover closes the ⌘V is sent. The popover never activates Toolcrab, but
/// it holds keyboard focus while open; the window server needs a moment after it closes to give
/// focus back to the active app, or the keys would reach no one.
pub const PASTE_DELAY: Duration = Duration::from_millis(80);

/// Paste only when the user wants it and the system allows posting keys.
pub fn effective_paste(paste_on_select: bool, accessibility_granted: bool) -> bool {
    paste_on_select && accessibility_granted
}

/// At the moment of pasting: the pasteboard changed since before the copy (it holds the
/// entry), and Toolcrab is not the active app (then ⌘V would land in its own settings window).
pub fn should_paste(count_before_copy: i64, count_now: i64, toolcrab_active: bool) -> bool {
    count_now != count_before_copy && !toolcrab_active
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
        assert!(should_paste(41, 42, false));
        assert!(
            !should_paste(42, 42, false),
            "the copy did not reach the pasteboard"
        );
        assert!(
            should_paste(42, 3, false),
            "a counter that went down also changed"
        );
    }

    #[test]
    fn never_pastes_into_toolcrab_itself() {
        assert!(!should_paste(41, 42, true));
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
