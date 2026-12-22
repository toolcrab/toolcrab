//! The pure rules of the "Apps" section: which tiles it shows, how they fall into rows, how the
//! keyboard selection moves, and the line shown instead of tiles.

use std::ops::Range;

use toolcrab_ui::tokens;

use crate::service::Item;
use crate::service::launcher::{OpenError, Snapshot};

/// The narrowest a tile gets; the tiles of a row share its width, so they are mostly wider.
pub const TILE_MIN_WIDTH: f32 = 76.0;
/// A tile's height: its icon and two lines of its name, with the padding and the outline.
pub const TILE_HEIGHT: f32 = 92.0;
/// The space between two tiles of a row and under a row.
pub const TILE_GAP: f32 = tokens::GAP;
pub const HEADING_HEIGHT: f32 = 24.0;
/// The search field's height (gpui-component's medium input).
pub const SEARCH_HEIGHT: f32 = 32.0;

/// The tiles under one heading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    MostUsed,
    All,
    /// What matches the typed text; it has no heading.
    Matches,
}

/// One tile. An app of `MostUsed` has a second one in `All`, so a tile is told apart by its
/// group and key, never by its title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tile {
    pub group: Group,
    /// `Item::key`.
    pub key: String,
    pub title: String,
}

/// A row of the list: a heading, or the tiles at these indexes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Heading(Group),
    Tiles(Range<usize>),
}

/// What an arrow key does to the selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Left,
    Right,
    Up,
    Down,
}

/// The line shown instead of tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateLine {
    /// The first scan has not ended.
    Looking,
    /// No scan has worked.
    Failed,
    NoMatch,
}

/// The tiles for `query` at `now` (`Launcher::unix_now`), group after group: the matches in
/// rank order, or for a blank query the most used apps and then every app.
pub fn tiles(snapshot: &Snapshot, query: &str, now: u64) -> Vec<Tile> {
    if !query.trim().is_empty() {
        return in_group(Group::Matches, snapshot.ranked(query, now)).collect();
    }
    let home = snapshot.home(now);
    in_group(Group::MostUsed, home.most_used)
        .chain(in_group(Group::All, home.all))
        .collect()
}

fn in_group(group: Group, items: Vec<&Item>) -> impl Iterator<Item = Tile> {
    items.into_iter().map(move |item| Tile {
        group,
        key: item.key.clone(),
        title: item.title.clone(),
    })
}

/// The line shown for `snapshot` when it gives `tiles` tiles for what is typed; `None`: the tiles show.
pub fn state_line(snapshot: &Snapshot, tiles: usize) -> Option<StateLine> {
    if snapshot.loading {
        Some(StateLine::Looking)
    } else if snapshot.scanned_at.is_none() {
        Some(StateLine::Failed)
    } else {
        (tiles == 0).then_some(StateLine::NoMatch)
    }
}

/// How many tiles of at least [`TILE_MIN_WIDTH`] fit side by side in `width`; at least one.
pub fn columns(width: f32) -> usize {
    (((width + TILE_GAP) / (TILE_MIN_WIDTH + TILE_GAP)) as usize).max(1)
}

/// `tiles` in rows of at most `columns`; each group starts a new row, under its heading.
pub fn rows(tiles: &[Tile], columns: usize) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut start = 0;
    for group in tiles.chunk_by(|a, b| a.group == b.group) {
        if group[0].group != Group::Matches {
            rows.push(Row::Heading(group[0].group));
        }
        let end = start + group.len();
        while start < end {
            let next = (start + columns.max(1)).min(end);
            rows.push(Row::Tiles(start..next));
            start = next;
        }
    }
    rows
}

/// The height of `rows` in the list, without the gap under the last one.
pub fn rows_height(rows: &[Row]) -> f32 {
    let height: f32 = rows
        .iter()
        .map(|row| match row {
            Row::Heading(_) => HEADING_HEIGHT,
            Row::Tiles(_) => TILE_HEIGHT + TILE_GAP,
        })
        .sum();
    (height - TILE_GAP).max(0.0)
}

/// The section's height with these `rows`, or with a state line when there are none.
pub fn section_height(rows: &[Row]) -> f32 {
    let body = match rows {
        [] => tokens::EMPTY_STATE_HEIGHT,
        rows => rows_height(rows),
    };
    SEARCH_HEIGHT + tokens::GAP + body
}

/// The index in `rows` of the row that holds tile `tile`.
pub fn row_of(rows: &[Row], tile: usize) -> Option<usize> {
    rows.iter()
        .position(|row| matches!(row, Row::Tiles(range) if range.contains(&tile)))
}

/// The tile selected after `step` from tile `from`. Left and right go through all tiles in
/// order, up and down keep the column or take the last tile of a shorter row; headings are
/// skipped. At an edge, and for a `from` in no row, the selection stays.
pub fn moved(rows: &[Row], from: usize, step: Step) -> usize {
    let lines: Vec<&Range<usize>> = rows
        .iter()
        .filter_map(|row| match row {
            Row::Tiles(range) => Some(range),
            Row::Heading(_) => None,
        })
        .collect();
    let Some(line) = lines.iter().position(|range| range.contains(&from)) else {
        return from;
    };
    let column = from - lines[line].start;
    let to_line = |line: Option<usize>| {
        line.and_then(|line| lines.get(line))
            .map_or(from, |range| (range.start + column).min(range.end - 1))
    };
    match step {
        Step::Left => from.saturating_sub(1),
        Step::Right => (from + 1).min(lines[lines.len() - 1].end - 1),
        Step::Up => to_line(line.checked_sub(1)),
        Step::Down => to_line(Some(line + 1)),
    }
}

/// Where the selection at `selected` of `old` goes when the tiles become `new`: with its tile
/// when that is still there, else to the same place, or the last tile. The first tile, which is
/// selected before the user chose any, stays the first.
pub fn kept_selection(old: &[Tile], selected: usize, new: &[Tile]) -> usize {
    if selected == 0 {
        return 0;
    }
    old.get(selected)
        .and_then(|tile| {
            new.iter()
                .position(|other| other.group == tile.group && other.key == tile.key)
        })
        .unwrap_or_else(|| selected.min(new.len().saturating_sub(1)))
}

/// The app the user should hear about after opening `title` ended with `result`, given the one
/// they hear about now (`failed`): a success clears it, a feature turned off changes nothing.
pub fn failed_after(
    failed: Option<String>,
    title: String,
    result: Result<(), OpenError>,
) -> Option<String> {
    match result {
        Ok(()) => None,
        Err(OpenError::NotRunning) => failed,
        Err(OpenError::Loading | OpenError::NotListed { .. } | OpenError::Failed { .. }) => {
            Some(title)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::UNIX_EPOCH;

    use super::*;
    use crate::service::tests::item;

    const STEPS: [Step; 4] = [Step::Left, Step::Right, Step::Up, Step::Down];

    fn group(group: Group, keys: &[&str]) -> Vec<Tile> {
        keys.iter()
            .map(|key| Tile {
                group,
                key: key.to_string(),
                title: "Siri".into(),
            })
            .collect()
    }

    /// Four most used tiles (0..4) and eight of all apps (4..12).
    fn home() -> Vec<Tile> {
        let mut tiles = group(Group::MostUsed, &["a", "b", "c", "d"]);
        tiles.extend(group(Group::All, &["a", "b", "c", "d", "e", "f", "g", "h"]));
        tiles
    }

    fn scanned(items: &[Item]) -> Snapshot {
        Snapshot {
            items: items.to_vec(),
            scanned_at: Some(UNIX_EPOCH),
            ..Snapshot::default()
        }
    }

    #[test]
    fn columns_follow_the_width_and_never_reach_zero() {
        let step = TILE_MIN_WIDTH + TILE_GAP;
        for (width, expected) in [
            (0.0, 1),
            (-20.0, 1),
            (TILE_MIN_WIDTH - 1.0, 1),
            (TILE_MIN_WIDTH, 1),
            (step + TILE_MIN_WIDTH - 0.5, 1),
            (step + TILE_MIN_WIDTH, 2),
            (step + TILE_MIN_WIDTH + 40.0, 2),
            (2.0 * step + TILE_MIN_WIDTH, 3),
            (99.0 * step + TILE_MIN_WIDTH, 100),
        ] {
            assert_eq!(columns(width), expected, "{width}");
        }
    }

    #[test]
    fn a_tile_is_never_narrower_than_its_minimum() {
        for width in (76..2000).map(|width| width as f32) {
            let columns = columns(width) as f32;
            let tile = (width - (columns - 1.0) * TILE_GAP) / columns;
            assert!(tile >= TILE_MIN_WIDTH, "{width}: {tile}");
            assert!(tile < 2.0 * TILE_MIN_WIDTH + TILE_GAP, "{width}: {tile}");
        }
    }

    #[test]
    fn a_blank_query_gives_the_most_used_then_all_and_a_query_the_matches() {
        let items = [
            item("siri.1", "Siri", &[]),
            item("siri.2", "Siri", &[]),
            item("zed", "Zed", &[]),
        ];
        let mut snapshot = scanned(&items);
        let shown = |snapshot: &Snapshot, query| -> Vec<(Group, String)> {
            tiles(snapshot, query, 100)
                .into_iter()
                .map(|tile| (tile.group, tile.key))
                .collect()
        };
        let all = [
            (Group::All, "siri.1".to_string()),
            (Group::All, "siri.2".into()),
            (Group::All, "zed".into()),
        ];
        assert_eq!(shown(&snapshot, ""), all, "nothing used: no such group");
        snapshot.usage.record("siri.2", 100);
        for blank in ["", "  "] {
            let tiles = shown(&snapshot, blank);
            assert_eq!(tiles[0], (Group::MostUsed, "siri.2".into()));
            assert_eq!(tiles[1..], all);
        }
        assert_eq!(
            shown(&snapshot, "siri"),
            [
                (Group::Matches, "siri.2".to_string()),
                (Group::Matches, "siri.1".into())
            ],
            "two apps of one name are two tiles, the used one first"
        );
        assert!(shown(&snapshot, "qqqq").is_empty());
    }

    #[test]
    fn the_state_line_tells_a_first_scan_a_failure_and_no_match_apart() {
        let loading = Snapshot {
            loading: true,
            ..Snapshot::default()
        };
        assert_eq!(state_line(&loading, 0), Some(StateLine::Looking));
        assert_eq!(
            state_line(&Snapshot::default(), 0),
            Some(StateLine::Failed),
            "ended without a list"
        );
        let listed = scanned(&[item("zed", "Zed", &[])]);
        assert_eq!(state_line(&listed, 0), Some(StateLine::NoMatch));
        assert_eq!(state_line(&listed, 1), None);
    }

    #[test]
    fn each_group_starts_a_row_under_its_heading_and_matches_have_none() {
        assert_eq!(
            rows(&home(), 3),
            [
                Row::Heading(Group::MostUsed),
                Row::Tiles(0..3),
                Row::Tiles(3..4),
                Row::Heading(Group::All),
                Row::Tiles(4..7),
                Row::Tiles(7..10),
                Row::Tiles(10..12),
            ]
        );
        let matches = group(Group::Matches, &["a", "b", "c", "d"]);
        assert_eq!(rows(&matches, 4), [Row::Tiles(0..4)], "exactly one row");
        assert_eq!(rows(&matches, 9), [Row::Tiles(0..4)]);
        assert_eq!(rows(&matches[..1], 1), [Row::Tiles(0..1)]);
        assert_eq!(rows(&matches[..2], 0).len(), 2, "no columns counts as one");
        assert!(rows(&[], 3).is_empty());
    }

    #[test]
    fn heights_count_headings_and_rows_without_a_gap_at_the_end() {
        assert_eq!(rows_height(&[]), 0.0);
        assert_eq!(rows_height(&[Row::Tiles(0..2)]), TILE_HEIGHT);
        let home = rows(&home(), 4);
        assert_eq!(
            rows_height(&home),
            2.0 * HEADING_HEIGHT + 3.0 * TILE_HEIGHT + 2.0 * TILE_GAP
        );
        assert_eq!(
            section_height(&[]),
            SEARCH_HEIGHT + tokens::GAP + tokens::EMPTY_STATE_HEIGHT
        );
    }

    #[test]
    fn left_and_right_go_through_both_groups_and_stop_at_the_ends() {
        let rows = rows(&home(), 3);
        for (from, left, right) in [
            (0, 0, 1),
            (2, 1, 3),
            // The last of the most used and the first of all apps.
            (3, 2, 4),
            (4, 3, 5),
            (11, 10, 11),
        ] {
            assert_eq!(moved(&rows, from, Step::Left), left, "left of {from}");
            assert_eq!(moved(&rows, from, Step::Right), right, "right of {from}");
        }
    }

    #[test]
    fn up_and_down_keep_the_column_or_take_the_end_of_a_shorter_row() {
        // 0 1 2 / 3 / 4 5 6 / 7 8 9 / 10 11
        let rows = rows(&home(), 3);
        for (from, up, down) in [
            (0, 0, 3),
            (2, 2, 3),
            (3, 0, 4),
            (4, 3, 7),
            (6, 3, 9),
            (8, 5, 11),
            (9, 6, 11),
            (10, 7, 10),
            (11, 8, 11),
        ] {
            assert_eq!(moved(&rows, from, Step::Up), up, "up from {from}");
            assert_eq!(moved(&rows, from, Step::Down), down, "down from {from}");
        }
    }

    #[test]
    fn the_selection_stays_with_no_tile_one_tile_or_an_unknown_one() {
        let one = rows(&group(Group::Matches, &["a"]), 3);
        for step in STEPS {
            assert_eq!(moved(&[], 0, step), 0);
            assert_eq!(moved(&one, 0, step), 0);
            assert_eq!(moved(&one, 5, step), 5, "in no row");
        }
    }

    #[test]
    fn row_of_finds_the_row_past_the_headings() {
        let rows = rows(&home(), 3);
        for (tile, row) in [(0, Some(1)), (3, Some(2)), (4, Some(4)), (11, Some(6))] {
            assert_eq!(row_of(&rows, tile), row, "{tile}");
        }
        assert_eq!(row_of(&rows, 12), None);
        assert_eq!(row_of(&[], 0), None);
    }

    #[test]
    fn the_selection_follows_its_tile_in_its_group() {
        let old = home();
        let mut new = group(Group::MostUsed, &["b", "a"]);
        new.extend(group(Group::All, &["a", "b", "c"]));
        assert_eq!(kept_selection(&old, 1, &new), 0, "b of the most used");
        assert_eq!(kept_selection(&old, 5, &new), 3, "b of all apps");
        assert_eq!(kept_selection(&old, 0, &new), 0, "the first stays first");
        assert_eq!(kept_selection(&old, 2, &new), 2, "gone: the same place");
        assert_eq!(kept_selection(&old, 11, &new), 4, "gone: the last tile");
        assert_eq!(kept_selection(&old, 11, &[]), 0);
        assert_eq!(kept_selection(&[], 3, &new), 3);
    }

    #[test]
    fn a_failure_stays_until_an_app_opens() {
        let failed = |title: &str| OpenError::Failed {
            title: title.into(),
            reason: "damaged".into(),
        };
        let gone = OpenError::NotListed { key: "z".into() };
        let after = |before: Option<&str>, result| {
            failed_after(before.map(str::to_string), "Zed".into(), result)
        };
        assert_eq!(after(None, Ok(())), None);
        assert_eq!(after(Some("Mail"), Ok(())), None);
        assert_eq!(after(None, Err(failed("Zed"))), Some("Zed".into()));
        assert_eq!(after(Some("Mail"), Err(gone)), Some("Zed".into()));
        assert_eq!(after(None, Err(OpenError::Loading)), Some("Zed".into()));
        assert_eq!(after(None, Err(OpenError::NotRunning)), None);
        assert_eq!(
            after(Some("Mail"), Err(OpenError::NotRunning)),
            Some("Mail".into())
        );
    }
}
