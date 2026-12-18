//! What a selection read decides the same way on every OS layer that asks an accessibility API
//! (macOS: Accessibility; Windows: UI Automation): how far up from an element it looks, how
//! long it may ask, and whether a plain click left a whole text field selected
//! (`click_verdict`).

use std::time::Duration;

/// How many parents of the element under the pointer are asked for a selection.
pub const MAX_PARENTS: usize = 5;
/// The longest a read keeps asking a slow app, over all its questions.
pub const READ_BUDGET: Duration = Duration::from_millis(500);

/// What a focused element is to a plain click's read, as the OS layer tells it from its role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// A password field.
    Secure,
    /// Not a text field.
    Other,
    /// A text field of one line.
    SingleLine,
    /// A text field that holds more than one line.
    MultiLine,
}

/// What a plain click left in its focused element (`click_verdict`): one variant per refusal,
/// in the order they are checked, then the two passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickVerdict {
    /// A password field: nothing more was asked.
    Secure,
    /// Not a text field, whatever its value or its ancestors tell.
    NotField,
    /// The field's frame does not hold the press or the release, or it tells no frame.
    Outside,
    /// It tells no selected range.
    NoRange,
    /// It tells neither its character count nor its value.
    NoTotal,
    /// Nothing selected, in a multi-line field or an empty field.
    Empty,
    /// Only a part of its value is selected.
    Part,
    /// A single-line field that holds text and shows no selection yet.
    Soon,
    /// All of its value is selected.
    Whole,
}

/// The first refusals of a focused `field` (`Secure`, `NotField`, `Outside`), `None` when it is
/// a text field holding the points: asks `inside` only for a field that is no password field.
pub fn field_refusal(field: Field, inside: impl FnOnce() -> bool) -> Option<ClickVerdict> {
    match field {
        Field::Secure => Some(ClickVerdict::Secure),
        Field::Other => Some(ClickVerdict::NotField),
        Field::SingleLine | Field::MultiLine => (!inside()).then_some(ClickVerdict::Outside),
    }
}

/// The verdict on a plain click's focused `field`. Asks, each only once the ones before passed:
/// `inside` (whether its frame holds the press and the release), `range` (its selected range
/// as a start and a length) and `total` (its length), both in UTF-16 units.
pub fn click_verdict(
    field: Field,
    inside: impl FnOnce() -> (bool, bool),
    range: impl FnOnce() -> Option<(isize, isize)>,
    total: impl FnOnce() -> Option<i64>,
) -> ClickVerdict {
    if let Some(refusal) = field_refusal(field, || inside() == (true, true)) {
        return refusal;
    }
    let Some((location, length)) =
        range().filter(|&(location, length)| location >= 0 && length >= 0)
    else {
        return ClickVerdict::NoRange;
    };
    let Some(total) = total().and_then(|total| isize::try_from(total).ok()) else {
        return ClickVerdict::NoTotal;
    };
    if length == 0 {
        if field == Field::SingleLine && total > 0 {
            ClickVerdict::Soon
        } else {
            ClickVerdict::Empty
        }
    } else if location == 0 && length == total {
        ClickVerdict::Whole
    } else {
        ClickVerdict::Part
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clicked(field: Field, range: Option<(isize, isize)>, total: i64) -> ClickVerdict {
        click_verdict(field, || (true, true), || range, || Some(total))
    }

    #[test]
    fn a_password_field_or_no_field_asks_nothing_more() {
        for (field, want) in [
            (Field::Secure, ClickVerdict::Secure),
            (Field::Other, ClickVerdict::NotField),
        ] {
            let got = click_verdict(
                field,
                || panic!("asked the frame"),
                || panic!("asked the range"),
                || panic!("asked the length"),
            );
            assert_eq!(got, want);
        }
    }

    #[test]
    fn a_press_is_in_the_field_only_inside_a_text_field_that_is_no_password_field() {
        for field in [Field::SingleLine, Field::MultiLine] {
            assert_eq!(field_refusal(field, || true), None, "{field:?}");
            let outside = field_refusal(field, || false);
            assert_eq!(outside, Some(ClickVerdict::Outside), "{field:?}");
        }
        for (field, want) in [
            (Field::Secure, ClickVerdict::Secure),
            (Field::Other, ClickVerdict::NotField),
        ] {
            let got = field_refusal(field, || panic!("asked the frame"));
            assert_eq!(got, Some(want));
        }
    }

    #[test]
    fn a_click_with_either_end_outside_the_field_asks_no_range() {
        for field in [Field::SingleLine, Field::MultiLine] {
            for inside in [(false, true), (true, false), (false, false)] {
                let got = click_verdict(
                    field,
                    || inside,
                    || panic!("asked the range"),
                    || panic!("asked the length"),
                );
                assert_eq!(got, ClickVerdict::Outside, "{field:?} {inside:?}");
            }
        }
    }

    #[test]
    fn a_range_or_a_length_not_told_gives_nothing() {
        for range in [None, Some((-1, 3)), Some((0, -1))] {
            let got = click_verdict(
                Field::SingleLine,
                || (true, true),
                || range,
                || panic!("asked the length"),
            );
            assert_eq!(got, ClickVerdict::NoRange, "{range:?}");
        }
        let got = click_verdict(Field::SingleLine, || (true, true), || Some((0, 3)), || None);
        assert_eq!(got, ClickVerdict::NoTotal);
    }

    #[test]
    fn only_a_single_line_field_with_text_may_select_all_soon() {
        assert_eq!(
            clicked(Field::SingleLine, Some((0, 0)), 23),
            ClickVerdict::Soon
        );
        assert_eq!(
            clicked(Field::SingleLine, Some((5, 0)), 23),
            ClickVerdict::Soon
        );
        assert_eq!(
            clicked(Field::SingleLine, Some((0, 0)), 0),
            ClickVerdict::Empty
        );
        assert_eq!(
            clicked(Field::MultiLine, Some((0, 0)), 23),
            ClickVerdict::Empty
        );
        assert_eq!(
            clicked(Field::MultiLine, Some((3, 0)), 23),
            ClickVerdict::Empty
        );
    }

    #[test]
    fn only_the_whole_value_passes_at_both_ends_of_the_value() {
        for field in [Field::SingleLine, Field::MultiLine] {
            assert_eq!(clicked(field, Some((0, 23)), 23), ClickVerdict::Whole);
            assert_eq!(clicked(field, Some((0, 1)), 1), ClickVerdict::Whole);
            assert_eq!(clicked(field, Some((1, 22)), 23), ClickVerdict::Part);
            assert_eq!(clicked(field, Some((0, 22)), 23), ClickVerdict::Part);
            assert_eq!(clicked(field, Some((0, 24)), 23), ClickVerdict::Part);
        }
    }
}
