//! The pure rules of the "Apps" section: which tiles it shows, how they fall into rows, how the
//! keyboard selection moves, and the line shown instead of tiles.

use std::ops::Range;
use std::time::{Duration, Instant};

use toolcrab_ui::feature::Action;
use toolcrab_ui::phrase::Mic;
use toolcrab_ui::{Lucide, Presentation, t, tokens};

use crate::service::launcher::{OpenError, Snapshot};
use crate::service::usage::Usage;
use crate::service::{Item, SourceId, action_key, rank};

/// The narrowest a tile gets; the tiles of a row share its width, so they are mostly wider.
pub const TILE_MIN_WIDTH: f32 = 76.0;
/// A tile's height: its icon, three lines of text (`Tile::title_lines`), the padding and the
/// outline.
pub const TILE_HEIGHT: f32 = 102.0;
/// The height of a tile that has a row of its own (`Layout::List`).
pub const LINE_HEIGHT: f32 = 56.0;
/// The space between two tiles of a row and under a row.
pub const TILE_GAP: f32 = tokens::GAP;
pub const HEADING_HEIGHT: f32 = 24.0;
/// The search field's height (gpui-component's medium input).
pub const SEARCH_HEIGHT: f32 = 32.0;
/// The height of the filter chips, which fit in one row at every width the section gets.
pub const CHIP_HEIGHT: f32 = 36.0;
/// The height of one line of the text under the search field that tells of a spoken phrase.
pub const PHRASE_LINE_HEIGHT: f32 = 18.0;
/// The most lines of that text; the tooltip has all of a longer one.
pub const PHRASE_LINES: usize = 2;
/// How long a [`Guard`] holds a tile.
pub const OPEN_GUARD: Duration = Duration::from_millis(600);

/// How the tiles stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// Side by side, the title under the icon.
    Grid,
    /// One under another, the title beside the icon.
    List,
}

impl Layout {
    pub fn of(presentation: Presentation) -> Self {
        match presentation {
            Presentation::Popover | Presentation::Island | Presentation::Window => Self::Grid,
            Presentation::Centre => Self::List,
        }
    }

    /// How many tiles stand side by side in `width`; in a grid as many of at least
    /// [`TILE_MIN_WIDTH`] as fit, and never none.
    pub fn columns(self, width: f32) -> usize {
        match self {
            Self::Grid => (((width + TILE_GAP) / (TILE_MIN_WIDTH + TILE_GAP)) as usize).max(1),
            Self::List => 1,
        }
    }

    pub fn tile_height(self) -> f32 {
        match self {
            Self::Grid => TILE_HEIGHT,
            Self::List => LINE_HEIGHT,
        }
    }
}

/// What the section lists; the chips under the search field choose it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    #[default]
    All,
    Apps,
    Actions,
}

impl Filter {
    /// In the order of the chips.
    pub const ALL: [Self; 3] = [Self::All, Self::Apps, Self::Actions];
}

/// The tiles under one heading, in the order the groups are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    MostUsed,
    All,
    /// Every action, while only actions are listed.
    Actions,
    /// What matches the typed text; it has no heading.
    Matches,
}

/// One tile. An app of `MostUsed` has a second one in `All`, so a tile is told apart by its
/// group and key, never by its title.
#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    pub group: Group,
    /// `Item::key`.
    pub key: String,
    pub title: String,
    /// What it runs; `None` for an app, the only thing `Launcher::open` may get.
    pub action: Option<Action>,
}

impl Tile {
    /// Whether `other` is this tile, perhaps with another title or state.
    fn is(&self, other: &Self) -> bool {
        self.group == other.group && self.key == other.key
    }

    /// The word under its title: a toggle's state.
    pub fn state_word(&self) -> Option<&str> {
        let toggle = self.action.as_ref()?.toggle.as_ref()?;
        Some(&toggle.word)
    }

    /// The most lines its title takes in a grid: a toggle's state has the last of a tile's three.
    pub fn title_lines(&self) -> usize {
        match self.state_word() {
            Some(_) => 2,
            None => 3,
        }
    }

    /// What assistive tools read: its title, and a toggle's state after it.
    pub fn label(&self) -> String {
        match self.state_word() {
            Some(word) => format!("{}, {word}", self.title),
            None => self.title.clone(),
        }
    }

    /// Whether it leaves the section open as it is: a toggle does, to show its new state.
    pub fn stays(&self) -> bool {
        self.state_word().is_some()
    }
}

/// The tiles that ignore a click or Enter for [`OPEN_GUARD`], so a double click or a late press
/// runs nothing twice and nothing that took the place of another tile.
#[derive(Debug, Default)]
pub struct Guard {
    every: Option<Instant>,
    /// Like `every`, until the user changes the list.
    replaced: Option<Instant>,
    /// By `Tile::key`, so a tile and its second one under another heading are held together.
    tiles: Vec<(String, Instant)>,
}

impl Guard {
    /// Holds every tile from `now`: other tiles may stand under the pointer.
    pub fn hold_every(&mut self, now: Instant) {
        self.every = Some(now);
    }

    /// Holds every tile from `now`: by itself, another tile became the selected one.
    pub fn hold_replaced(&mut self, now: Instant) {
        self.replaced = Some(now);
    }

    /// Ends what `hold_replaced` began: the user made a new list. What ran stays held.
    pub fn release_replaced(&mut self) {
        self.replaced = None;
    }

    /// Holds only the tiles of `key` from `now`: the others kept their places.
    pub fn hold(&mut self, key: &str, now: Instant) {
        self.tiles
            .retain(|(other, at)| other != key && in_guard(*at, now));
        self.tiles.push((key.to_string(), now));
    }

    pub fn holds(&self, key: &str, now: Instant) -> bool {
        let own = self.tiles.iter().find(|(other, _)| other == key);
        self.every
            .into_iter()
            .chain(self.replaced)
            .chain(own.map(|(_, at)| *at))
            .any(|at| in_guard(at, now))
    }
}

fn in_guard(at: Instant, now: Instant) -> bool {
    now.duration_since(at) < OPEN_GUARD
}

/// A row of the list: a heading, the tiles at these indexes, or the state line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Heading(Group),
    Tiles(Range<usize>),
    State(StateLine),
}

/// What an arrow key does to the selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Left,
    Right,
    Up,
    Down,
}

/// The line shown instead of tiles, or under them in place of the apps that are missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateLine {
    /// The first scan has not ended.
    Looking,
    /// No scan has worked.
    Failed,
    /// Nothing under this filter.
    NoMatch(Filter),
    /// Only actions are listed, and no running feature has any.
    NoActions,
}

/// The tiles `filter` lets through for `query` by `usage` at `now` (`Launcher::unix_now`), group
/// after group: the matches in rank order; for a blank query the most used and then every app,
/// or every action in the order of `actions`.
pub fn tiles(
    snapshot: &Snapshot,
    actions: &[Action],
    usage: &Usage,
    filter: Filter,
    query: &str,
    now: u64,
) -> Vec<Tile> {
    let action_items: Vec<Item> = actions.iter().map(action_item).collect();
    let (apps, action_items) = match filter {
        Filter::All => (&snapshot.items[..], &action_items[..]),
        Filter::Apps => (&snapshot.items[..], &[][..]),
        Filter::Actions => (&[][..], &action_items[..]),
    };
    let items = apps.iter().chain(action_items);
    let tile = |group, item: &Item| Tile {
        group,
        key: item.key.clone(),
        title: item.title.clone(),
        action: match item.source {
            SourceId::Apps => None,
            SourceId::Actions => action_of(&item.key, actions).cloned(),
        },
    };
    if !query.trim().is_empty() {
        return rank::ranked(query, items, usage, now)
            .into_iter()
            .map(|item| tile(Group::Matches, item))
            .collect();
    }
    if filter == Filter::Actions {
        return items.map(|item| tile(Group::Actions, item)).collect();
    }
    let home = rank::home(items, usage, now);
    let most_used = home
        .most_used
        .into_iter()
        .map(|item| tile(Group::MostUsed, item));
    let all = home.all.into_iter().map(|item| tile(Group::All, item));
    most_used.chain(all).collect()
}

fn action_of<'a>(key: &str, actions: &'a [Action]) -> Option<&'a Action> {
    actions.iter().find(|action| action_key(&action.id) == key)
}

/// `fresh`, the tiles of the same query and filter made again, with every tile of `old` that still
/// exists in its old order and as it is now, also when its new title no longer matches. A tile only
/// `fresh` has goes behind the one before it there.
pub fn in_place(
    old: &[Tile],
    fresh: Vec<Tile>,
    snapshot: &Snapshot,
    actions: &[Action],
) -> Vec<Tile> {
    let again = |tile: &Tile| {
        let action = match tile.action {
            Some(_) => Some(action_of(&tile.key, actions)?.clone()),
            None => None,
        };
        let title = match &action {
            Some(action) => action.title.to_string(),
            None => {
                let item = snapshot.items.iter().find(|item| item.key == tile.key)?;
                item.title.clone()
            }
        };
        Some(Tile {
            title,
            action,
            ..tile.clone()
        })
    };
    let mut tiles: Vec<Tile> = old.iter().filter_map(again).collect();
    let mut next = 0;
    for tile in fresh {
        let place = tiles.iter().position(|other| other.is(&tile));
        let place = place.unwrap_or_else(|| {
            let follows = next > 0 && tiles[next - 1].group == tile.group;
            let place = if follows {
                next
            } else {
                let first = tiles.iter().position(|other| other.group >= tile.group);
                first.unwrap_or(tiles.len())
            };
            tiles.insert(place, tile);
            place
        });
        next = place + 1;
    }
    tiles
}

/// Whether the first scan ended between `old` and `new`, or the first one that worked did.
pub fn first_scan_ended(old: &Snapshot, new: &Snapshot) -> bool {
    old.loading && !new.loading || old.scanned_at.is_none() && new.scanned_at.is_some()
}

fn action_item(action: &Action) -> Item {
    Item {
        source: SourceId::Actions,
        key: action_key(&action.id),
        title: action.title.to_string(),
        keywords: Vec::new(),
    }
}

/// The line shown for `snapshot` when `filter` and `query` give `tiles` tiles; `None`: only the
/// tiles show. While there is no list of apps it shows under the tiles of actions too.
pub fn state_line(
    snapshot: &Snapshot,
    filter: Filter,
    query: &str,
    tiles: usize,
) -> Option<StateLine> {
    if filter != Filter::Actions && snapshot.scanned_at.is_none() {
        Some(match snapshot.loading {
            true => StateLine::Looking,
            false => StateLine::Failed,
        })
    } else if tiles > 0 {
        None
    } else if filter == Filter::Actions && query.trim().is_empty() {
        Some(StateLine::NoActions)
    } else {
        Some(StateLine::NoMatch(filter))
    }
}

/// `tiles` in rows of at most `columns`, then the `state` line; each group starts a new row,
/// under its heading.
pub fn rows(tiles: &[Tile], columns: usize, state: Option<StateLine>) -> Vec<Row> {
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
    rows.extend(state.map(Row::State));
    rows
}

/// The height of `rows` of `layout` in the list, without the gap under a last row of tiles.
pub fn rows_height(rows: &[Row], layout: Layout) -> f32 {
    let height: f32 = rows
        .iter()
        .map(|row| match row {
            Row::Heading(_) => HEADING_HEIGHT,
            Row::Tiles(_) => layout.tile_height() + TILE_GAP,
            Row::State(_) => tokens::EMPTY_STATE_HEIGHT,
        })
        .sum();
    match rows.last() {
        Some(Row::Tiles(_)) => height - TILE_GAP,
        _ => height,
    }
}

/// The section's height with these `rows` of `layout` under the search field and the chips, and
/// with `phrase_lines` lines of the text of a spoken phrase (0: it does not show).
pub fn section_height(rows: &[Row], layout: Layout, phrase_lines: usize) -> f32 {
    let phrase = match phrase_lines {
        0 => 0.0,
        lines => phrase_height(lines) + tokens::GAP,
    };
    SEARCH_HEIGHT + tokens::GAP + phrase + CHIP_HEIGHT + tokens::GAP + rows_height(rows, layout)
}

/// The height of `lines` lines of the text of a spoken phrase.
pub fn phrase_height(lines: usize) -> f32 {
    lines as f32 * PHRASE_LINE_HEIGHT
}

/// The microphone button's icon and what a click on it does, its tooltip and its name for
/// assistive technology; `None`: no button.
pub fn mic_button(mic: Mic) -> Option<(Lucide, String)> {
    Some(match mic {
        Mic::Absent => return None,
        Mic::NeedsSetup => (Lucide::Mic, t!("launcher.section.mic_set_up")),
        Mic::Idle => (Lucide::Mic, t!("launcher.section.mic_say")),
        Mic::Listening => (Lucide::CircleStop, t!("launcher.section.mic_stop")),
        Mic::Decoding => (Lucide::Mic, t!("settings.dictation.voice_phrase_decoding")),
    })
}

/// The text under the search field: what the microphone does, else the `reason` why the last
/// phrase gave no text.
pub fn phrase_line(mic: Mic, reason: Option<&str>) -> Option<String> {
    match mic {
        Mic::Absent => None,
        Mic::Listening => Some(t!("settings.dictation.voice_phrase_listening")),
        Mic::Decoding => Some(t!("settings.dictation.voice_phrase_decoding")),
        Mic::NeedsSetup | Mic::Idle => reason.map(str::to_string),
    }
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
            Row::Heading(_) | Row::State(_) => None,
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
        .and_then(|tile| new.iter().position(|other| other.is(tile)))
        .unwrap_or_else(|| selected.min(new.len().saturating_sub(1)))
}

/// Whether [`kept_selection`] selects another tile than the one at `selected` of `old`: that one
/// is gone, or it was the first and another tile now stands before it.
pub fn selection_replaced(old: &[Tile], selected: usize, new: &[Tile]) -> bool {
    let now = new.get(kept_selection(old, selected, new));
    old.get(selected)
        .zip(now)
        .is_some_and(|(before, now)| !now.is(before))
}

/// Whether the user should hear that the opening which ended with `result` failed; `None`: what
/// they hear about now stays (the feature was turned off).
pub fn fails(result: &Result<(), OpenError>) -> Option<bool> {
    match result {
        Ok(()) => Some(false),
        Err(OpenError::NotRunning) => None,
        Err(
            OpenError::Loading
            | OpenError::NotListed { .. }
            | OpenError::Failed { .. }
            | OpenError::FileGone
            | OpenError::FileFailed,
        ) => Some(true),
    }
}

#[cfg(test)]
mod tests {
    use std::time::UNIX_EPOCH;

    use toolcrab_ui::feature::{Run, Toggle};

    use super::*;
    use crate::service::tests::item;

    fn action(id: &'static str, title: &'static str, on: Option<bool>) -> Action {
        Action {
            id: id.into(),
            title: title.into(),
            icon: Lucide::Play,
            toggle: on.map(|on| Toggle {
                on,
                word: if on { "On" } else { "Off" }.into(),
            }),
            run: Run::ShowTool("timer"),
        }
    }

    const STEPS: [Step; 4] = [Step::Left, Step::Right, Step::Up, Step::Down];

    fn group(group: Group, keys: &[&str]) -> Vec<Tile> {
        keys.iter()
            .map(|key| Tile {
                group,
                key: key.to_string(),
                title: "Siri".into(),
                action: None,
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
            assert_eq!(Layout::Grid.columns(width), expected, "{width}");
        }
    }

    #[test]
    fn a_tile_is_never_narrower_than_its_minimum() {
        for width in (76..2000).map(|width| width as f32) {
            let columns = Layout::Grid.columns(width) as f32;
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
            tiles(snapshot, &[], &snapshot.usage, Filter::All, query, 100)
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
    fn an_action_and_an_app_of_one_title_are_two_tiles_that_know_what_they_run() {
        let snapshot = scanned(&[item("color.pick", "Pick", &[])]);
        let pick = action("color.pick", "Pick", None);
        for actions in [
            [pick.clone(), action("z", "Zed", None)],
            [action("z", "Zed", None), pick.clone()],
        ] {
            let tiles = tiles(
                &snapshot,
                &actions,
                &snapshot.usage,
                Filter::All,
                "pick",
                100,
            );
            let shown: Vec<_> = tiles
                .iter()
                .map(|tile| (tile.key.as_str(), tile.action.as_ref()))
                .collect();
            assert_eq!(
                shown,
                [("action:color.pick", Some(&pick)), ("color.pick", None)]
            );
        }
    }

    #[test]
    fn only_a_used_action_that_is_offered_is_in_the_empty_field() {
        let mut snapshot = scanned(&[item("zed", "Zed", &[])]);
        for key in ["action:a", "action:gone", "a"] {
            snapshot.usage.record(key, 100);
        }
        let actions = [action("a", "Alpha", None), action("b", "Beta", None)];
        let keys = |query| -> Vec<String> {
            let tiles = tiles(
                &snapshot,
                &actions,
                &snapshot.usage,
                Filter::All,
                query,
                100,
            );
            tiles.into_iter().map(|tile| tile.key).collect()
        };
        assert_eq!(keys(""), ["action:a", "zed"]);
        assert_eq!(keys("beta"), ["action:b"], "an unused one by typing");
        assert!(keys("gone").is_empty());
    }

    #[test]
    fn each_filter_lists_its_own_for_a_blank_and_a_typed_query() {
        let mut snapshot = scanned(&[item("zed", "Zed", &[]), item("timer", "Timer", &[])]);
        // Declared in no order of title or usage.
        let actions = [
            action("z", "Zoom", None),
            action("t", "Timer", Some(false)),
            action("a", "Awake", None),
        ];
        for key in ["timer", "action:a", "action:a"] {
            snapshot.usage.record(key, 100);
        }
        let shown = |filter, query| -> Vec<(Group, String)> {
            tiles(&snapshot, &actions, &snapshot.usage, filter, query, 100)
                .into_iter()
                .map(|tile| (tile.group, tile.key))
                .collect()
        };
        let group = |group: Group, keys: &[&str]| -> Vec<(Group, String)> {
            keys.iter().map(|key| (group, key.to_string())).collect()
        };
        for blank in ["", "  "] {
            let mut all = group(Group::MostUsed, &["action:a", "timer"]);
            all.extend(group(Group::All, &["timer", "zed"]));
            assert_eq!(shown(Filter::All, blank), all);
            let mut apps = group(Group::MostUsed, &["timer"]);
            apps.extend(group(Group::All, &["timer", "zed"]));
            assert_eq!(shown(Filter::Apps, blank), apps);
            let actions = group(Group::Actions, &["action:z", "action:t", "action:a"]);
            assert_eq!(shown(Filter::Actions, blank), actions, "as declared");
        }
        for (filter, query, keys) in [
            (Filter::All, "timer", &["timer", "action:t"][..]),
            (Filter::Apps, "timer", &["timer"]),
            (Filter::Actions, "timer", &["action:t"]),
            (Filter::Apps, "awake", &[]),
            (Filter::Actions, "zed", &[]),
            (Filter::All, "qqqq", &[]),
            (Filter::Apps, "qqqq", &[]),
            (Filter::Actions, "qqqq", &[]),
        ] {
            let matches = group(Group::Matches, keys);
            assert_eq!(shown(filter, query), matches, "{filter:?} {query}");
        }
    }

    #[test]
    fn without_a_list_of_apps_the_actions_show_over_the_state_line() {
        let loading = Snapshot {
            loading: true,
            ..Snapshot::default()
        };
        for (mut snapshot, line) in [
            (loading, StateLine::Looking),
            (Snapshot::default(), StateLine::Failed),
        ] {
            snapshot.usage.record("action:a", 100);
            let actions = [action("a", "Alpha", None), action("b", "Beta", None)];
            let no_match = Some(StateLine::NoMatch(Filter::Actions));
            for (filter, query, count, shown) in [
                (Filter::All, "", 1, Some(line)),
                (Filter::All, " ", 1, Some(line)),
                (Filter::All, "bet", 1, Some(line)),
                (Filter::All, "qqqq", 0, Some(line)),
                (Filter::Apps, "", 0, Some(line)),
                (Filter::Apps, "bet", 0, Some(line)),
                (Filter::Actions, "", 2, None),
                (Filter::Actions, "bet", 1, None),
                (Filter::Actions, "qqqq", 0, no_match),
            ] {
                let tiles = tiles(&snapshot, &actions, &snapshot.usage, filter, query, 100);
                assert_eq!(tiles.len(), count, "{filter:?} {query:?}");
                let state = state_line(&snapshot, filter, query, count);
                assert_eq!(state, shown, "{filter:?} {query:?}");
            }
        }
    }

    fn keys(tiles: &[Tile]) -> Vec<&str> {
        tiles.iter().map(|tile| tile.key.as_str()).collect()
    }

    #[test]
    fn made_again_the_tiles_keep_their_places_and_take_their_new_state() {
        let mut snapshot = scanned(&[item("mute", "Mute app", &[])]);
        let mut actions = vec![
            action("all", "Mute all", Some(false)),
            action("mic", "Mute mic", Some(false)),
        ];
        let made = |snapshot: &Snapshot, actions: &[Action]| {
            tiles(snapshot, actions, &snapshot.usage, Filter::All, "mute", 100)
        };
        let old = made(&snapshot, &actions);
        assert_eq!(keys(&old), ["action:all", "mute", "action:mic"]);
        snapshot.usage.record("action:mic", 100);
        // The new title no longer matches the query.
        actions[1] = action("mic", "Hear me", Some(true));
        let anew = made(&snapshot, &actions);
        assert_eq!(keys(&anew), ["action:all", "mute"]);
        let kept = in_place(&old, anew, &snapshot, &actions);
        assert_eq!(keys(&kept), keys(&old));
        assert_eq!(kept[2].label(), "Hear me, On");
        actions[1] = action("mic", "Mute mic", Some(true));
        let anew = made(&snapshot, &actions);
        assert_eq!(keys(&anew)[0], "action:mic", "ordered anew it is first");
        let kept = in_place(&old, anew, &snapshot, &actions);
        assert_eq!(keys(&kept), keys(&old));
    }

    #[test]
    fn a_tile_that_goes_or_comes_leaves_the_others_in_their_order() {
        let old = home();
        let left: Vec<Item> = ["a", "c", "d", "f", "g", "h"]
            .map(|key| item(key, "Siri", &[]))
            .to_vec();
        let kept = in_place(&old, Vec::new(), &scanned(&left), &[]);
        let expected = ["a", "c", "d", "a", "c", "d", "f", "g", "h"];
        assert_eq!(keys(&kept), expected, "b and e are gone");

        let old = group(Group::All, &["c", "a", "b"]);
        let items = ["0", "a", "b", "b2", "c", "z"].map(|key| item(key, "Siri", &[]));
        let snapshot = scanned(&items);
        let fresh = group(Group::All, &["0", "a", "b", "b2", "c", "z"]);
        let joined = in_place(&old, fresh.clone(), &snapshot, &[]);
        assert_eq!(keys(&joined), ["0", "c", "z", "a", "b", "b2"]);

        // A group that comes goes before a later one, and never splits one.
        let mut both = group(Group::MostUsed, &["b"]);
        both.extend(fresh);
        let joined = in_place(&old, both, &snapshot, &[]);
        let expected = ["b", "0", "c", "z", "a", "b", "b2"];
        assert_eq!(keys(&joined), expected);
        assert!(joined.is_sorted_by_key(|tile| tile.group));
        let mut old = group(Group::MostUsed, &["a", "c"]);
        old.extend(group(Group::All, &["a"]));
        let mut fresh = group(Group::MostUsed, &["a"]);
        fresh.extend(group(Group::All, &["0", "a"]));
        let joined = in_place(&old, fresh, &snapshot, &[]);
        assert_eq!(keys(&joined), ["a", "c", "0", "a"]);
        assert!(joined.is_sorted_by_key(|tile| tile.group));

        assert!(in_place(&[], Vec::new(), &snapshot, &[]).is_empty());
    }

    #[test]
    fn the_first_scan_ends_once_and_a_retry_that_works_counts_too() {
        let loading = Snapshot {
            loading: true,
            ..Snapshot::default()
        };
        let (failed, listed) = (Snapshot::default(), scanned(&[]));
        for (old, new, ended) in [
            (&loading, &loading, false),
            (&loading, &failed, true),
            (&loading, &listed, true),
            (&failed, &failed, false),
            (&failed, &listed, true),
            (&listed, &listed, false),
            (&listed, &loading, false),
        ] {
            assert_eq!(first_scan_ended(old, new), ended, "{old:?} {new:?}");
        }
    }

    #[test]
    fn only_a_toggle_has_a_state_word_and_stays() {
        let tile = |action| Tile {
            group: Group::Matches,
            key: "a".into(),
            title: "Alpha".into(),
            action,
        };
        for (on, word, label) in [
            (None, None, "Alpha"),
            (Some(true), Some("On"), "Alpha, On"),
            (Some(false), Some("Off"), "Alpha, Off"),
        ] {
            let tile = tile(Some(action("a", "Alpha", on)));
            assert_eq!((tile.state_word(), tile.stays()), (word, on.is_some()));
            assert_eq!(tile.label(), label);
        }
        let app = tile(None);
        assert_eq!((app.state_word(), app.stays()), (None, false));
        assert_eq!(app.label(), "Alpha");
    }

    #[test]
    fn a_title_gets_the_line_a_state_word_does_not_take() {
        let tile = |action| Tile {
            group: Group::All,
            key: "a".into(),
            title: "Start a timer for 5 minutes".into(),
            action,
        };
        let lines = |action| tile(action).title_lines();
        assert_eq!(lines(Some(action("a", "Alpha", Some(true)))), 2);
        assert_eq!(lines(Some(action("a", "Alpha", Some(false)))), 2);
        assert_eq!(lines(Some(action("a", "Alpha", None))), 3);
        assert_eq!(lines(None), 3, "an app");
    }

    #[test]
    fn the_state_line_tells_no_match_from_no_actions() {
        let listed = scanned(&[item("zed", "Zed", &[])]);
        for filter in Filter::ALL {
            let no_match = Some(StateLine::NoMatch(filter));
            assert_eq!(state_line(&listed, filter, "qqqq", 0), no_match);
            for query in ["", "z"] {
                assert_eq!(state_line(&listed, filter, query, 1), None);
            }
        }
        for snapshot in [&listed, &Snapshot::default()] {
            for blank in ["", "  "] {
                let state = state_line(snapshot, Filter::Actions, blank, 0);
                assert_eq!(state, Some(StateLine::NoActions));
            }
        }
        let no_apps = state_line(&scanned(&[]), Filter::Apps, "", 0);
        assert_eq!(no_apps, Some(StateLine::NoMatch(Filter::Apps)));
    }

    #[test]
    fn each_group_starts_a_row_under_its_heading_and_matches_have_none() {
        assert_eq!(
            rows(&home(), 3, None),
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
        assert_eq!(
            rows(&matches, 4, None),
            [Row::Tiles(0..4)],
            "exactly one row"
        );
        assert_eq!(rows(&matches, 9, None), [Row::Tiles(0..4)]);
        assert_eq!(rows(&matches[..1], 1, None), [Row::Tiles(0..1)]);
        assert_eq!(
            rows(&matches[..2], 0, None).len(),
            2,
            "no columns counts as one"
        );
        assert!(rows(&[], 3, None).is_empty());
        let state = Some(StateLine::Failed);
        assert_eq!(rows(&[], 3, state), [Row::State(StateLine::Failed)]);
        assert_eq!(
            rows(&group(Group::Actions, &["a", "b"]), 1, state),
            [
                Row::Heading(Group::Actions),
                Row::Tiles(0..1),
                Row::Tiles(1..2),
                Row::State(StateLine::Failed),
            ],
            "the state line is the last row"
        );
    }

    #[test]
    fn heights_count_headings_and_rows_without_a_gap_at_the_end() {
        assert_eq!(rows_height(&[], Layout::Grid), 0.0);
        assert_eq!(rows_height(&[Row::Tiles(0..2)], Layout::Grid), TILE_HEIGHT);
        let home = rows(&home(), 4, None);
        assert_eq!(
            rows_height(&home, Layout::Grid),
            2.0 * HEADING_HEIGHT + 3.0 * TILE_HEIGHT + 2.0 * TILE_GAP
        );
        let state = Row::State(StateLine::Looking);
        let head = SEARCH_HEIGHT + CHIP_HEIGHT + 2.0 * tokens::GAP;
        assert_eq!(
            section_height(std::slice::from_ref(&state), Layout::Grid, 0),
            head + tokens::EMPTY_STATE_HEIGHT
        );
        assert_eq!(
            section_height(&home, Layout::Grid, 0),
            head + rows_height(&home, Layout::Grid)
        );
        assert_eq!(
            rows_height(&[Row::Tiles(0..2), state], Layout::Grid),
            TILE_HEIGHT + TILE_GAP + tokens::EMPTY_STATE_HEIGHT,
            "the gap stays above a state line"
        );
    }

    #[test]
    fn a_list_has_one_tile_a_row_at_every_width_and_its_own_heights() {
        for width in [0.0, 308.0, 616.0, 5000.0] {
            assert_eq!(Layout::List.columns(width), 1, "{width}");
        }
        let home = rows(&home(), Layout::List.columns(616.0), None);
        assert_eq!(home.len(), 2 + 12, "two headings and every tile");
        assert_eq!(
            rows_height(&home, Layout::List),
            2.0 * HEADING_HEIGHT + 12.0 * LINE_HEIGHT + 11.0 * TILE_GAP
        );
        for presentation in [
            Presentation::Popover,
            Presentation::Island,
            Presentation::Window,
        ] {
            assert_eq!(Layout::of(presentation), Layout::Grid);
        }
        assert_eq!(Layout::of(Presentation::Centre), Layout::List);
    }

    #[test]
    fn in_a_list_up_and_down_go_by_one_tile_over_the_heading_and_stop_at_the_ends() {
        let rows = rows(&home(), 1, None);
        for (from, up, down) in [(0, 0, 1), (3, 2, 4), (4, 3, 5), (11, 10, 11)] {
            assert_eq!(moved(&rows, from, Step::Up), up, "up from {from}");
            assert_eq!(moved(&rows, from, Step::Down), down, "down from {from}");
        }
    }

    #[test]
    fn left_and_right_go_through_both_groups_and_stop_at_the_ends() {
        let rows = rows(&home(), 3, None);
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
        let rows = rows(&home(), 3, None);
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
        let one = rows(&group(Group::Matches, &["a"]), 3, None);
        for step in STEPS {
            assert_eq!(moved(&[], 0, step), 0);
            assert_eq!(moved(&one, 0, step), 0);
            assert_eq!(moved(&one, 5, step), 5, "in no row");
        }
    }

    #[test]
    fn row_of_finds_the_row_past_the_headings() {
        let rows = rows(&home(), 3, None);
        for (tile, row) in [(0, Some(1)), (3, Some(2)), (4, Some(4)), (11, Some(6))] {
            assert_eq!(row_of(&rows, tile), row, "{tile}");
        }
        assert_eq!(row_of(&rows, 12), None);
        assert_eq!(row_of(&[], 0), None);
        let state = [Row::Tiles(0..1), Row::State(StateLine::Failed)];
        assert_eq!(row_of(&state, 1), None);
        assert_eq!(moved(&state, 0, Step::Down), 0, "nothing to select there");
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
    fn the_selection_is_replaced_when_another_tile_is_selected_than_before() {
        let old = home();
        let mut new = group(Group::MostUsed, &["b", "a"]);
        new.extend(group(Group::All, &["a", "b", "c"]));
        for (selected, replaced) in [
            (0, true),
            (1, false),
            (2, true),
            (5, false),
            (6, false),
            (11, true),
            (12, false),
        ] {
            assert_eq!(
                selection_replaced(&old, selected, &new),
                replaced,
                "{selected}"
            );
        }
        assert!(selection_replaced(&old, 0, &old[1..]), "the first one went");
        let mut joined = group(Group::MostUsed, &["z"]);
        joined.extend(old.clone());
        assert!(selection_replaced(&old, 0, &joined), "z before the first");
        for selected in 1..old.len() {
            assert!(!selection_replaced(&old, selected, &joined), "one further");
        }
        for selected in 0..old.len() {
            assert!(!selection_replaced(&old, selected, &old), "as it was");
            assert!(!selection_replaced(&old, selected, &[]), "nothing to run");
        }
        assert!(!selection_replaced(&[], 0, &new), "nothing was selected");
        assert!(!selection_replaced(&[], 0, &[]));
    }

    #[test]
    fn a_guard_holds_one_key_or_every_tile_until_its_time_is_over() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut guard = Guard::default();
        assert!(!guard.holds("a", start));
        guard.hold("a", start);
        assert!(guard.holds("a", start) && guard.holds("a", at(599)));
        assert!(!guard.holds("b", start) && !guard.holds("a", at(600)));
        guard.hold("b", at(400));
        assert!(guard.holds("a", at(500)), "b does not free a");
        assert!(guard.holds("b", at(999)) && !guard.holds("a", at(999)));
        guard.hold("a", at(700));
        assert!(guard.holds("a", at(1299)), "held again from the later time");
        guard.hold_every(at(1300));
        assert!(guard.holds("a", at(1899)) && guard.holds("c", at(1899)));
        assert!(!guard.holds("a", at(1900)) && !guard.holds("c", at(1900)));
    }

    #[test]
    fn a_new_list_ends_only_the_hold_of_a_replaced_selection() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut guard = Guard::default();
        guard.release_replaced();
        guard.hold_replaced(start);
        assert!(guard.holds("a", at(599)) && !guard.holds("a", at(600)));
        guard.release_replaced();
        assert!(!guard.holds("a", start));

        guard.hold("a", start);
        guard.hold_replaced(at(100));
        assert!(guard.holds("b", at(100)));
        guard.release_replaced();
        assert!(guard.holds("a", at(100)) && !guard.holds("b", at(100)));

        guard.hold_every(at(200));
        guard.hold_replaced(at(300));
        assert!(guard.holds("b", at(899)), "the later of the two");
        guard.release_replaced();
        assert!(guard.holds("b", at(799)) && !guard.holds("b", at(800)));
    }

    #[test]
    fn an_opening_fails_unless_it_opened_or_the_feature_is_off() {
        let failed = OpenError::Failed {
            title: "Zed".into(),
            reason: "damaged".into(),
        };
        let gone = OpenError::NotListed { key: "z".into() };
        assert_eq!(fails(&Ok(())), Some(false));
        for error in [failed, gone, OpenError::Loading] {
            assert_eq!(fails(&Err(error)), Some(true));
        }
        assert_eq!(fails(&Err(OpenError::NotRunning)), None);
    }

    #[test]
    fn each_microphone_state_has_its_button_and_its_line() {
        let listening = Some("Listening… Click to stop");
        let decoding = "Recognizing the phrase…";
        for (mic, button, line, line_after_failure) in [
            (Mic::Absent, None, None, None),
            (
                Mic::NeedsSetup,
                Some((Lucide::Mic, "Set up dictation")),
                None,
                Some("why"),
            ),
            (
                Mic::Idle,
                Some((Lucide::Mic, "Say what to find")),
                None,
                Some("why"),
            ),
            (
                Mic::Listening,
                Some((Lucide::CircleStop, "Stop listening")),
                listening,
                listening,
            ),
            (
                Mic::Decoding,
                Some((Lucide::Mic, decoding)),
                Some(decoding),
                Some(decoding),
            ),
        ] {
            let button = button.map(|(icon, label)| (icon, label.to_string()));
            assert_eq!(mic_button(mic), button, "{mic:?}");
            assert_eq!(phrase_line(mic, None).as_deref(), line, "{mic:?}");
            let after = phrase_line(mic, Some("why"));
            assert_eq!(after.as_deref(), line_after_failure, "{mic:?}");
        }
    }

    #[test]
    fn the_phrases_text_adds_its_lines_and_one_gap() {
        for rows in [vec![], vec![Row::Heading(Group::All), Row::Tiles(0..1)]] {
            let height = |lines| section_height(&rows, Layout::Grid, lines);
            for lines in [1, PHRASE_LINES] {
                let more = height(lines) - height(0);
                assert_eq!(more, lines as f32 * PHRASE_LINE_HEIGHT + tokens::GAP);
            }
        }
    }
}
