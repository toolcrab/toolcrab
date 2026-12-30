//! What the history's controls say about choosing an entry: the row's tooltip and the "without
//! formatting" button. Whether and when choosing pastes is [`toolcrab_ui::paste`].

use toolcrab_ui::t;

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
    fn row_tooltip_names_what_a_click_does() {
        assert_eq!(row_tooltip(true), "Click to paste (↩)");
        assert_eq!(row_tooltip(false), "Click to copy (↩)");
    }
}
