//! Two-column layout of cards and widgets: each half or full width, halves paired.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Span {
    Half,
    Full,
}

/// One row of items: one across the row, or two halves side by side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row<T> {
    Full(T),
    Pair(T, T),
}

/// The rows for `items` in `columns` columns. With one column every item is full width; with
/// two, neighbouring half items share a row and a half item without a partner fills its row.
pub fn rows<T: Copy>(items: &[(T, Span)], columns: usize) -> Vec<Row<T>> {
    let mut rows = Vec::new();
    let mut waiting: Option<T> = None;
    for (item, span) in items {
        match (columns >= 2, span, waiting.take()) {
            (true, Span::Half, Some(left)) => rows.push(Row::Pair(left, *item)),
            (true, Span::Half, None) => waiting = Some(*item),
            (_, _, left) => {
                rows.extend(left.map(Row::Full));
                rows.push(Row::Full(*item));
            }
        }
    }
    rows.extend(waiting.map(Row::Full));
    rows
}
