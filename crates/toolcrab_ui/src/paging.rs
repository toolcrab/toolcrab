//! A long list draws a page of rows, and a "Show more" row under them adds the next page.
//!
//! Every row of a gpui list is built and laid out on each frame, so a list of hundreds of rows
//! makes scrolling lag. The app's inner scroll areas hand the wheel on at their ends
//! (`scroll::ChainScroll`), which gpui's virtual lists do not; a page keeps them plain.

use gpui::prelude::*;
use gpui::{App, ClickEvent, ElementId, Window, div};
use gpui_component::Sizable;
use gpui_component::button::{Button, ButtonVariants};

use crate::t;

/// Rows a list draws at first, and how many more each "Show more" adds.
pub const PAGE: usize = 50;

/// How far down a list draws its rows; one per list, kept across frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paging {
    limit: usize,
}

impl Default for Paging {
    fn default() -> Self {
        Self { limit: PAGE }
    }
}

impl Paging {
    /// How many of `len` rows to draw: at most the pages shown so far.
    pub fn visible(&self, len: usize) -> usize {
        len.min(self.limit)
    }

    /// Whether rows past the drawn ones remain, so the list ends with "Show more".
    pub fn has_more(&self, len: usize) -> bool {
        len > self.limit
    }

    /// Draws the next page too.
    pub fn more(&mut self) {
        self.limit = self.limit.saturating_add(PAGE);
    }

    /// Draws whole pages down to row `index`, so a row picked by the keyboard is drawn.
    pub fn reveal(&mut self, index: usize) {
        let pages = index / PAGE + 1;
        self.limit = self.limit.max(pages.saturating_mul(PAGE));
    }

    /// Back to the first page, for a list whose rows were replaced (a new search).
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// The row at the end of a paged list; `on_click` should call [`Paging::more`] and redraw.
pub fn show_more(
    id: impl Into<ElementId>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div().flex().flex_none().justify_center().py_1().child(
        Button::new(id)
            .xsmall()
            .ghost()
            .label(t!("ui.paging.show_more"))
            .on_click(on_click),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_list_draws_every_row_and_no_more_row() {
        let paging = Paging::default();
        for len in [0, 1, PAGE - 1, PAGE] {
            assert_eq!(paging.visible(len), len, "{len}");
            assert!(!paging.has_more(len), "{len}");
        }
    }

    #[test]
    fn one_row_past_a_page_waits_behind_show_more() {
        let paging = Paging::default();
        assert_eq!(paging.visible(PAGE + 1), PAGE);
        assert!(paging.has_more(PAGE + 1));
        assert_eq!(paging.visible(10_000), PAGE);
    }

    #[test]
    fn show_more_adds_one_page_until_the_end() {
        let mut paging = Paging::default();
        paging.more();
        assert_eq!(paging.visible(10_000), 2 * PAGE);
        assert_eq!(paging.visible(PAGE + 1), PAGE + 1);
        assert!(!paging.has_more(PAGE + 1));
        assert!(!paging.has_more(2 * PAGE));
        assert!(paging.has_more(2 * PAGE + 1));
    }

    #[test]
    fn deleting_the_last_drawn_row_pulls_the_next_one_up() {
        let paging = Paging::default();
        // 51 rows, the 50th deleted: 50 left, all drawn, no "Show more".
        assert_eq!(paging.visible(PAGE), PAGE);
        assert!(!paging.has_more(PAGE));
        // 60 rows, one deleted: still a full page drawn.
        assert_eq!(paging.visible(59), PAGE);
        assert!(paging.has_more(59));
    }

    #[test]
    fn reveal_draws_whole_pages_down_to_the_row() {
        let mut paging = Paging::default();
        paging.reveal(0);
        assert_eq!(paging, Paging::default());
        paging.reveal(PAGE - 1);
        assert_eq!(paging.visible(10_000), PAGE);
        paging.reveal(PAGE);
        assert_eq!(paging.visible(10_000), 2 * PAGE);
        paging.reveal(3 * PAGE + 7);
        assert_eq!(paging.visible(10_000), 4 * PAGE);
        // Never draws fewer than before.
        paging.reveal(1);
        assert_eq!(paging.visible(10_000), 4 * PAGE);
    }

    #[test]
    fn reset_goes_back_to_the_first_page() {
        let mut paging = Paging::default();
        paging.more();
        paging.more();
        paging.reset();
        assert_eq!(paging.visible(10_000), PAGE);
    }

    #[test]
    fn the_limit_never_overflows() {
        let mut paging = Paging {
            limit: usize::MAX - 1,
        };
        paging.more();
        assert_eq!(paging.visible(usize::MAX), usize::MAX);
        paging.reveal(usize::MAX);
        assert_eq!(paging.visible(usize::MAX), usize::MAX);
    }
}
