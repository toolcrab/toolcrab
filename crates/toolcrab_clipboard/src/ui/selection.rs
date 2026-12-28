//! The keyboard selection in the history's list or cards. Pure logic, no GPUI.
//!
//! The selection remembers the entry id, so it stays on the same entry when rows above it
//! appear or disappear. When the selected entry itself goes away, the row now at the same
//! position is selected (clamped to the end). Moving stops at the first and last row; it does
//! not wrap around.

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Selection {
    id: Option<String>,
    index: usize,
}

impl Selection {
    /// Fits the selection to the rows now visible (ids in display order) and returns the
    /// selected index, or `None` when there are no rows.
    pub fn sync(&mut self, visible: &[&str]) -> Option<usize> {
        if visible.is_empty() {
            self.id = None;
            self.index = 0;
            return None;
        }
        if let Some(position) = self
            .id
            .as_deref()
            .and_then(|id| visible.iter().position(|row| *row == id))
        {
            self.index = position;
        } else {
            self.index = self.index.min(visible.len() - 1);
            self.id = Some(visible[self.index].to_string());
        }
        Some(self.index)
    }

    /// Moves by `delta` rows, stopping at the ends. Returns the new index.
    pub fn move_by(&mut self, delta: isize, visible: &[&str]) -> Option<usize> {
        let current = self.sync(visible)?;
        let last = visible.len() - 1;
        self.index = current.saturating_add_signed(delta).min(last);
        self.id = Some(visible[self.index].to_string());
        Some(self.index)
    }

    /// Back to the first row, e.g. after the search query changed.
    pub fn reset(&mut self) {
        self.id = None;
        self.index = 0;
    }

    /// The selected entry id after [`Selection::sync`].
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }
}

/// The id of the `n`-th visible row, counting from 1.
pub fn nth<'a>(visible: &[&'a str], n: usize) -> Option<&'a str> {
    n.checked_sub(1)
        .and_then(|index| visible.get(index))
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_list_has_no_selection() {
        let mut selection = Selection::default();
        assert_eq!(selection.sync(&[]), None);
        assert_eq!(selection.move_by(1, &[]), None);
        assert_eq!(selection.move_by(-1, &[]), None);
        assert_eq!(selection.id(), None);
    }

    #[test]
    fn first_row_is_selected_by_default() {
        let mut selection = Selection::default();
        assert_eq!(selection.sync(&["a", "b"]), Some(0));
        assert_eq!(selection.id(), Some("a"));
    }

    #[test]
    fn one_row_stays_selected_whatever_the_move() {
        let mut selection = Selection::default();
        for delta in [1, -1, 5, -5] {
            assert_eq!(selection.move_by(delta, &["only"]), Some(0), "{delta}");
        }
        assert_eq!(selection.id(), Some("only"));
    }

    #[test]
    fn moves_stop_at_both_ends() {
        let rows = ["a", "b", "c"];
        let mut selection = Selection::default();
        assert_eq!(selection.move_by(-1, &rows), Some(0), "no wrap at the top");
        assert_eq!(selection.move_by(1, &rows), Some(1));
        assert_eq!(selection.move_by(1, &rows), Some(2));
        assert_eq!(
            selection.move_by(1, &rows),
            Some(2),
            "no wrap at the bottom"
        );
        assert_eq!(selection.id(), Some("c"));
        assert_eq!(selection.move_by(-10, &rows), Some(0));
        assert_eq!(selection.move_by(10, &rows), Some(2));
    }

    #[test]
    fn follows_the_entry_when_a_row_appears_above() {
        let mut selection = Selection::default();
        selection.move_by(1, &["a", "b", "c"]);
        assert_eq!(selection.sync(&["new", "a", "b", "c"]), Some(2));
        assert_eq!(selection.id(), Some("b"));
    }

    #[test]
    fn follows_the_entry_when_a_row_above_goes() {
        let mut selection = Selection::default();
        selection.move_by(2, &["a", "b", "c"]);
        assert_eq!(selection.sync(&["b", "c"]), Some(1));
        assert_eq!(selection.id(), Some("c"));
    }

    #[test]
    fn deleting_the_selected_first_row_selects_the_next() {
        let mut selection = Selection::default();
        selection.sync(&["a", "b", "c"]);
        assert_eq!(selection.sync(&["b", "c"]), Some(0));
        assert_eq!(selection.id(), Some("b"));
    }

    #[test]
    fn deleting_the_selected_middle_row_selects_the_one_that_takes_its_place() {
        let mut selection = Selection::default();
        selection.move_by(1, &["a", "b", "c"]);
        assert_eq!(selection.sync(&["a", "c"]), Some(1));
        assert_eq!(selection.id(), Some("c"));
    }

    #[test]
    fn deleting_the_selected_last_row_selects_the_new_last() {
        let mut selection = Selection::default();
        selection.move_by(2, &["a", "b", "c"]);
        assert_eq!(selection.sync(&["a", "b"]), Some(1));
        assert_eq!(selection.id(), Some("b"));
    }

    #[test]
    fn deleting_the_only_row_empties_the_selection() {
        let mut selection = Selection::default();
        selection.sync(&["a"]);
        assert_eq!(selection.sync(&[]), None);
        assert_eq!(selection.id(), None);
        assert_eq!(
            selection.sync(&["z"]),
            Some(0),
            "a new row is selected again"
        );
    }

    #[test]
    fn filtering_out_the_selected_entry_clamps_to_its_position() {
        let mut selection = Selection::default();
        selection.move_by(3, &["a", "b", "c", "d"]);
        assert_eq!(selection.sync(&["a", "b"]), Some(1));
        assert_eq!(selection.id(), Some("b"));
    }

    #[test]
    fn reset_selects_the_first_row_again() {
        let mut selection = Selection::default();
        selection.move_by(2, &["a", "b", "c"]);
        selection.reset();
        assert_eq!(selection.sync(&["a", "b", "c"]), Some(0));
    }

    #[test]
    fn nth_counts_from_one() {
        let rows = ["a", "b", "c"];
        assert_eq!(nth(&rows, 0), None);
        assert_eq!(nth(&rows, 1), Some("a"));
        assert_eq!(nth(&rows, 3), Some("c"));
        assert_eq!(nth(&rows, 4), None);
        assert_eq!(nth(&[], 1), None);
    }
}
