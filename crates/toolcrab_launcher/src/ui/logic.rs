//! The pure rules of the "Launcher" section: which tiles it shows, how they fall into rows, how
//! the keyboard selection moves, and the line shown instead of tiles.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use toolcrab_core::calendar;
use toolcrab_ui::feature::Action;
use toolcrab_ui::phrase::{Line, Mic, SetupButton};
use toolcrab_ui::{Lucide, Presentation, i18n, key, t, tokens};

use super::card;
use super::searched;
use super::strip;
use super::times::{Name, Named, Period, Times};
use super::understand::{Found, understand};
use crate::LauncherSettings;
use crate::service::files::find::{Between, MassKey, Only, has_word, score_paths};
use crate::service::files::kind::FileKind;
use crate::service::files::recent::Reason;
use crate::service::files::roots::FolderState;
use crate::service::files::search::{FileResults, FileRow, Mass, RecentFiles};
use crate::service::files::service::FolderStatus;
use crate::service::launcher::{OpenError, Snapshot};
use crate::service::score::{Query, Score, score_prepared};
use crate::service::usage::Usage;
use crate::service::{FILE_KEY, Item, SourceId, action_key, file_key, rank};

/// The narrowest a tile gets; the tiles of a row share its width, so they are mostly wider.
pub const TILE_MIN_WIDTH: f32 = 76.0;
/// A tile's height: its icon, [`TILE_TEXT_LINES`] lines of text, the padding and the outline.
pub const TILE_HEIGHT: f32 = 84.0;
/// The most lines of text under a tile's icon: its title, and a toggle's state.
pub const TILE_TEXT_LINES: usize = 2;
/// The height of a tile that has a row of its own (`Layout::List`).
pub const LINE_HEIGHT: f32 = 44.0;
/// The height of a file, which has a row of its own in both layouts: its name over its folder,
/// and the outline.
pub const FILE_HEIGHT: f32 = 48.0;
/// The space between two tiles of a row and under a row.
pub const TILE_GAP: f32 = tokens::GAP;
pub const HEADING_HEIGHT: f32 = 24.0;
/// The search field's height (gpui-component's medium input).
pub const SEARCH_HEIGHT: f32 = 32.0;
/// The height of a filter chip, the same in every row of them ([`chip_rows`]).
pub const CHIP_HEIGHT: f32 = 28.0;
/// The strip of times, the same with bars or without: a full bar, the gap and the name under it,
/// and the padding of the button around them.
pub const STRIP_HEIGHT: f32 = BAR_HEIGHT + BAR_GAP + BAR_NAME_LINE + 2.0 * BAR_PADDING;
/// The pane of the selected file beside the list, and the gap between them.
pub const PANE_WIDTH: f32 = 288.0;
pub const PANE_GAP: f32 = 12.0;
/// The bar with the most matches.
pub const BAR_HEIGHT: f32 = 28.0;
pub const BAR_GAP: f32 = 4.0;
pub const BAR_NAME_LINE: f32 = 14.0;
pub const BAR_PADDING: f32 = 5.0;
/// The height of one line of the text under the search field that tells of a spoken phrase.
pub const PHRASE_LINE_HEIGHT: f32 = 18.0;
/// The most lines of that text beside no button; the tooltip has all of a longer one.
pub const PHRASE_LINES: usize = 2;
/// The button beside that text.
pub const PHRASE_BUTTON_HEIGHT: f32 = 28.0;
/// How long a [`Guard`] holds a tile.
pub const OPEN_GUARD: Duration = Duration::from_millis(600);
/// How long the selection stays on a file before its picture is asked for.
pub const PICTURE_REST: Duration = Duration::from_millis(150);
/// The letters and digits a text needs before `Filter::All` asks for files.
pub const MIN_LETTERS_IN_ALL: usize = 2;
/// The letters and digits a text needs before `Filter::Files` asks for files.
pub const MIN_LETTERS_IN_FILES: usize = 1;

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
    Files,
}

impl Filter {
    /// In the order of the chips.
    pub const ALL: [Self; 4] = [Self::All, Self::Apps, Self::Actions, Self::Files];
}

/// The tiles under one heading, in the order the groups are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    MostUsed,
    All,
    /// Every action, while only actions are listed.
    Actions,
    /// The apps and actions that match the typed text well; it has no heading.
    Matches,
    /// The files that match the typed text, all of them when one matches it well.
    Files,
    /// The apps and actions that match it less well. They go on the rows of `Matches` unless files
    /// stand between the two.
    WeakMatches,
    /// In place of `Files` among other matches when none of the files matches well.
    WeakFiles,
}

impl Group {
    /// Whether the tiles of both are one list when no other group stands between them.
    fn joins(self, other: Self) -> bool {
        let matches = |group| matches!(group, Self::Matches | Self::WeakMatches);
        let files = |group| matches!(group, Self::Files | Self::WeakFiles);
        self == other || matches(self) && matches(other) || files(self) && files(other)
    }
}

/// What a file stands under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileHeading {
    /// The first file of the answer.
    Best,
    Time(Period),
    /// The files of [`FileAnswer::mass`].
    Mass,
    /// The files of [`FileAnswer::recent`].
    Recent,
}

/// What a tile stands for.
#[derive(Debug, Clone, PartialEq)]
pub enum TileKind {
    /// The only kind whose key `Launcher::open` may get.
    App,
    Action(Action),
    /// Never an `Item`, and so never in `Snapshot::items`.
    File(Arc<FileRow>),
}

/// One tile. An app of `MostUsed` has a second one in `All`, so a tile is told apart by its
/// group and key, never by its title.
#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    pub group: Group,
    /// `Item::key`; for a file its exact path in a form of its own, not to be read back.
    pub key: String,
    pub title: String,
    pub kind: TileKind,
    /// `None` for a tile that stands under the heading of its group.
    pub heading: Option<FileHeading>,
}

impl Tile {
    /// The tile of `row` in `Group::Files` under `heading` with `score`, that for the text it is
    /// shown for.
    fn of_file(row: &FileRow, score: Score, heading: Option<FileHeading>) -> Self {
        // `Debug` keeps apart the names that are not valid Unicode.
        let key = file_key(&row.path).unwrap_or_else(|| format!("{FILE_KEY}{:?}", row.path));
        Self {
            group: Group::Files,
            key,
            title: row.name.clone(),
            kind: TileKind::File(Arc::new(FileRow {
                score,
                ..row.clone()
            })),
            heading,
        }
    }

    /// Whether `other` is this tile, perhaps with another title or state.
    fn is(&self, other: &Self) -> bool {
        self.group.joins(other.group) && self.key == other.key
    }

    pub fn is_file(&self) -> bool {
        matches!(self.kind, TileKind::File(_))
    }

    /// What it runs; `None` for an app and a file.
    pub fn action(&self) -> Option<&Action> {
        match &self.kind {
            TileKind::Action(action) => Some(action),
            TileKind::App | TileKind::File(_) => None,
        }
    }

    /// The mass of files it is drawn as; `None` under the heading of that mass, as each file is
    /// drawn as itself there.
    pub fn mass(&self) -> Option<&Mass> {
        let TileKind::File(file) = &self.kind else {
            return None;
        };
        let heading = self.heading.filter(|heading| *heading != FileHeading::Mass);
        heading.and(file.mass.as_ref())
    }

    /// The word under its title: a toggle's state.
    pub fn state_word(&self) -> Option<&str> {
        let toggle = self.action()?.toggle.as_ref()?;
        Some(&toggle.word)
    }

    /// The most lines its title takes in a grid: a toggle's state has the last of the tile's.
    pub fn title_lines(&self) -> usize {
        match self.state_word() {
            Some(_) => TILE_TEXT_LINES - 1,
            None => TILE_TEXT_LINES,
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

/// The tiles that ignore a click or Enter, for [`OPEN_GUARD`] or until their opening ends, so a
/// double click or a late press runs nothing twice and nothing that took the place of another tile.
#[derive(Debug, Default)]
pub struct Guard {
    every: Option<Instant>,
    /// By `Tile::key`, so a tile and its second one under another heading are held together.
    tiles: Vec<(String, Instant)>,
    /// Like `tiles`, until the user changes the list. A key held again is in it twice.
    replaced: Vec<(String, Instant)>,
    /// The `Tile::key`s whose opening has not ended.
    pending: Vec<String>,
}

impl Guard {
    /// Holds every tile from `now`: other tiles may stand under the pointer.
    pub fn hold_every(&mut self, now: Instant) {
        self.every = Some(now);
    }

    /// Holds the tiles of `keys` from `now`: the list changed by itself ([`keys_to_hold`]). Those
    /// an earlier change holds stay held for their own time.
    pub fn hold_replaced<'a>(&mut self, keys: impl IntoIterator<Item = &'a str>, now: Instant) {
        self.replaced.retain(|(_, at)| in_guard(*at, now));
        let held = keys.into_iter().map(|key| (key.to_string(), now));
        self.replaced.extend(held);
    }

    /// Ends what `hold_replaced` began: the user made a new list. What ran stays held.
    pub fn release_replaced(&mut self) {
        self.replaced.clear();
    }

    /// Holds only the tiles of `key` from `now`: the others kept their places.
    pub fn hold(&mut self, key: &str, now: Instant) {
        self.tiles
            .retain(|(other, at)| other != key && in_guard(*at, now));
        self.tiles.push((key.to_string(), now));
    }

    /// Holds the tiles of `key` for any time, until [`Guard::release_pending`]: their opening is
    /// under way.
    pub fn hold_pending(&mut self, key: &str) {
        if !self.pending.iter().any(|other| other == key) {
            self.pending.push(key.to_string());
        }
    }

    /// The opening of `key` ended, well or not. What else holds its tiles stays.
    pub fn release_pending(&mut self, key: &str) {
        self.pending.retain(|other| other != key);
    }

    pub fn holds(&self, key: &str, now: Instant) -> bool {
        if self.pending.iter().any(|other| other == key) {
            return true;
        }
        let mut own = self.tiles.iter().chain(&self.replaced);
        self.every.is_some_and(|at| in_guard(at, now))
            || own.any(|(other, at)| other == key && in_guard(*at, now))
    }
}

/// Whether `now` is within [`OPEN_GUARD`] of `at`.
pub fn in_guard(at: Instant, now: Instant) -> bool {
    now.duration_since(at) < OPEN_GUARD
}

/// A row of the list: a heading of a group or of files, what was understood in the text, the strip
/// of times, the tiles at these indexes, the file at this one, the state line, the `lines` lines of
/// text under it that say where files were searched, or the card that offers `folders` folders to
/// search and says so in `lines` lines of text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Heading(Group),
    FileHeading(FileHeading),
    Understood,
    Strip,
    Tiles(Range<usize>),
    File(usize),
    State(StateLine),
    Searched { lines: usize },
    Card { folders: usize, lines: usize },
}

impl Row {
    /// The indexes of the tiles in it; `None` when there is nothing to select.
    fn tiles(&self) -> Option<Range<usize>> {
        match self {
            Self::Tiles(range) => Some(range.clone()),
            Self::File(tile) => Some(*tile..*tile + 1),
            Self::Heading(_)
            | Self::FileHeading(_)
            | Self::Understood
            | Self::Strip
            | Self::State(_)
            | Self::Searched { .. }
            | Self::Card { .. } => None,
        }
    }
}

/// What an arrow key does to the selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Left,
    Right,
    Up,
    Down,
}

/// The line shown instead of tiles, or under them in place of the apps that are missing or the
/// files that may still come or were not found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateLine {
    /// The first scan has not ended.
    Looking,
    /// No scan has worked.
    Failed,
    /// Nothing under this filter; that of Files also says under All that no file was found.
    NoMatch(Filter),
    /// Only actions are listed, and no running feature has any.
    NoActions,
    /// Only files are listed, and the search for them is off.
    FilesOff,
    /// The text asks for files, and the first look into some folder has not ended.
    ReadingFolders,
    /// Only files are listed, and the text does not ask for any yet.
    TypeForFiles,
}

/// How far the search for files is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileState {
    /// `launcher.folders` is absent or does not fit: no folder was chosen yet, not even none.
    NotSetUp,
    Off,
    /// On, but no folder is chosen.
    NoFolders,
    /// The chosen folders are read for the first time; what is found so far can be shown.
    Reading,
    Ready,
}

impl FileState {
    /// Whether folders must be chosen before any file can be found, which the card offers.
    pub fn wants_folders(self) -> bool {
        matches!(self, Self::NotSetUp | Self::NoFolders)
    }
}

/// How far the search is by `settings`, with the last known states of its `folders` and whether
/// each was read before. The settings tell whether it is on: `folders` is empty in both cases.
pub fn file_state(
    settings: &LauncherSettings,
    folders: &[FolderStatus],
    was_read: impl Fn(&Path) -> bool,
) -> FileState {
    let Some(chosen) = &settings.folders else {
        return FileState::NotSetUp;
    };
    if !settings.files {
        return FileState::Off;
    }
    if chosen.is_empty() {
        return FileState::NoFolders;
    }
    let is_read = folders.iter().any(|status| was_read(&status.chosen));
    let is_coming = |status: &FolderStatus| {
        matches!(status.state, FolderState::Waiting | FolderState::Reading)
            && !status.is_still_refused
    };
    // One that cannot be read must not look as if it were being read for ever.
    if !is_read && (folders.is_empty() || folders.iter().any(is_coming)) {
        FileState::Reading
    } else {
        FileState::Ready
    }
}

/// The last answer of the file search, which may be that of an earlier request. The default one
/// gives no file.
#[derive(Debug, Clone, Default)]
pub struct FileAnswer {
    /// `FileSearch::results`.
    pub results: Arc<FileResults>,
    /// What `FileSearch::ask_phrase` returned last.
    pub newest: u64,
    /// The periods the files are wanted by now.
    pub times: Times,
    /// The only period whose files are wanted now; `None` for all.
    pub only: Option<Period>,
    /// The only mass whose files are wanted now, whatever `only` is: that is what is listed again
    /// after it.
    pub mass: Option<ChosenMass>,
    /// The only kind whose files are wanted now; `None` for every one.
    pub kind: Option<FileKind>,
    /// The only stretch of time whose files are wanted now, also when `only` or `mass` names some
    /// of them; `None` for every time.
    pub between: Option<Between>,
    /// The files to go on with, listed alone while the field is blank.
    pub recent: Arc<RecentFiles>,
}

/// A mass of files that is listed file by file, as its row was when it was chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChosenMass {
    pub key: MassKey,
    /// The name of its folder, to show.
    pub name: String,
    pub count: usize,
}

/// What the text of the search field asks for under a filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    pub filter: Filter,
    /// The field's text exactly as it is, to match apps and actions with.
    pub text: String,
    /// The text to match the names of files with: `text`, but the words left over when some were
    /// left out (`Understood::leaves_out`). Those may be none. All of `text` when `is_whole`.
    pub name: String,
    /// The range is one of `text`, as that of `time`.
    pub kind: Option<Found<FileKind>>,
    pub time: Option<Found<Named>>,
    /// Whether the files wanted are those with all of `text` in the name, as none was found for
    /// the phrase: `kind` and `time` only tell then what its words could mean.
    pub is_whole: bool,
}

impl Asked {
    /// What `text` asks for under `filter`. A kind and a time are understood only where files are
    /// listed, the time by `times`.
    pub fn new(filter: Filter, text: &str, times: &Times) -> Self {
        let plain = Self::plain(filter, text);
        if matches!(filter, Filter::Apps | Filter::Actions) {
            return plain;
        }
        let understood = understand(text, times);
        if !understood.leaves_out {
            return plain;
        }
        Self {
            name: understood.name,
            kind: understood.kind,
            time: understood.time,
            ..plain
        }
    }

    /// As [`Asked::new`], with nothing understood in `text`.
    pub fn plain(filter: Filter, text: &str) -> Self {
        Self {
            filter,
            text: text.to_string(),
            name: text.to_string(),
            kind: None,
            time: None,
            is_whole: false,
        }
    }

    /// Whether a kind or a time was found in the text.
    pub fn is_phrase(&self) -> bool {
        self.kind.is_some() || self.time.is_some()
    }

    /// Takes all of the text for a name ([`Self::is_whole`]).
    pub fn take_whole(&mut self) {
        self.name.clone_from(&self.text);
        self.is_whole = true;
    }

    /// The only kind of file that is wanted.
    pub fn wanted_kind(&self) -> Option<FileKind> {
        let kind = self.kind.as_ref().filter(|_| !self.is_whole);
        kind.map(|kind| kind.value)
    }

    fn wanted_time(&self) -> Option<Named> {
        let time = self.time.as_ref().filter(|_| !self.is_whole);
        time.map(|time| time.value)
    }

    /// The only stretch of time that is wanted, unless a period holds it all.
    pub fn wanted_between(&self) -> Option<Between> {
        self.wanted_time().and_then(|time| time.between)
    }

    /// The period that the text chooses: the one that holds all of the time it names.
    pub fn wanted_period(&self) -> Option<Period> {
        match self.wanted_time() {
            Some(Named {
                name: Name::Period(period),
                between: None,
            }) => Some(period),
            _ => None,
        }
    }

    fn is_field_blank(&self) -> bool {
        self.text.trim().is_empty()
    }

    /// Whether the file search is to be asked. Of the name only letters and digits count, of any
    /// script.
    pub fn asks_files(&self) -> bool {
        let least = match self.filter {
            Filter::All => MIN_LETTERS_IN_ALL,
            Filter::Files => MIN_LETTERS_IN_FILES,
            Filter::Apps | Filter::Actions => return false,
        };
        self.is_phrase() || self.name.chars().filter(|c| c.is_alphanumeric()).count() >= least
    }

    /// Whether the files to go on with are what is listed.
    pub fn lists_recent(&self) -> bool {
        self.filter == Filter::Files && self.is_field_blank()
    }

    /// Whether the file search reads a word in the name; without one it finds every file.
    pub fn has_word(&self) -> bool {
        has_word(&self.name)
    }
}

impl FileAnswer {
    /// `mass`, else `only`, as the file search is asked for it.
    pub fn wanted(&self) -> Option<Only> {
        if let Some(mass) = &self.mass {
            return Some(Only::Mass(mass.key.clone()));
        }
        self.times.span(self.only?).map(Only::Span)
    }

    /// Whether it answers the newest request and this very [`Asked::name`], for the files wanted
    /// now.
    pub fn is_for(&self, name: &str) -> bool {
        self.results.generation == self.newest && self.results.text == name && self.is_of_wanted()
    }

    /// Whether it was made for the spans, the kind, the stretch of time and the files wanted now,
    /// for whatever text.
    fn is_of_wanted(&self) -> bool {
        self.results.spans == *self.times.spans()
            && self.results.kind == self.kind
            && self.results.between == self.between
            && self.results.only == self.wanted()
    }

    /// Whether it was made for this very name and the spans, the kind and the stretch of time
    /// wanted now, but for another period or mass: it stands in until the answer for the wanted
    /// ones is there. One made for a mass never does, as it lacks all other files.
    fn is_of_other_choice(&self, name: &str) -> bool {
        !matches!(self.results.only, Some(Only::Mass(_)))
            && self.results.text == name
            && self.results.spans == *self.times.spans()
            && self.results.kind == self.kind
            && self.results.between == self.between
            && self.results.only != self.wanted()
    }

    /// The heading of the chosen mass or period, whose control leads back.
    fn chosen(&self) -> Option<FileHeading> {
        match self.mass {
            Some(_) => Some(FileHeading::Mass),
            None => self.only.map(FileHeading::Time),
        }
    }

    /// The heading all its shown files are under: that of the wanted mass or period, or that of an
    /// answer for a period which stands in for all files.
    fn one_heading(&self) -> Option<FileHeading> {
        let of_results = || {
            let Some(Only::Span(span)) = &self.results.only else {
                return None;
            };
            Some(FileHeading::Time(self.times.period(*span)))
        };
        self.chosen().or_else(of_results)
    }

    /// How many files match `name` ([`Asked::name`]) in the period of `heading`, also those without
    /// a row; `None` for the best match, for the files to go on with and until an answer for `name`
    /// is there, of whatever choice of files but a mass. For the heading of the mass the number it
    /// was chosen with.
    pub fn count(&self, name: &str, heading: FileHeading) -> Option<usize> {
        let period = match heading {
            FileHeading::Best | FileHeading::Recent => return None,
            FileHeading::Mass => return self.mass.as_ref().map(|mass| mass.count),
            FileHeading::Time(period) => period,
        };
        let counts = &self.results.counts;
        let is_known = self.is_for(name) || self.is_of_other_choice(name);
        let span = self.times.span(period).filter(|_| is_known)?;
        counts.get(span).copied()
    }

    /// Why `tile` is among the files to go on with, and how many seconds before `now` that
    /// happened; `None` under any other heading, also for a file that is among them.
    pub fn reason_of(&self, tile: &Tile, now: u64) -> Option<(Reason, u64)> {
        let TileKind::File(row) = &tile.kind else {
            return None;
        };
        if tile.heading != Some(FileHeading::Recent) {
            return None;
        }
        let file = (self.recent.files.iter()).find(|file| file.row.path == row.path)?;
        let seconds = now.saturating_add_signed(file.moment.saturating_neg());
        Some((file.reason, seconds))
    }
}

/// The files shown for `asked`, in the order of the answer, each with its score for the name. While
/// `answer` is that of another request or name, those of its files that match this name too, but
/// none when it was made for other spans, another kind or another stretch of time, or for another
/// name and another choice of files. Of another choice for the same name, those that are wanted
/// now; for a mass that is the row which stands for it.
fn file_rows<'a>(answer: &'a FileAnswer, asked: &Asked) -> Vec<(&'a FileRow, Score)> {
    let name = &asked.name;
    let is_usable = answer.is_of_wanted() || answer.is_of_other_choice(name);
    if !asked.asks_files() || !is_usable {
        return Vec::new();
    }
    let wanted = answer.wanted();
    let is_wanted = |row: &FileRow| match &wanted {
        None => true,
        Some(Only::Span(span)) => *span == row.span,
        Some(Only::Mass(key)) => {
            answer.is_of_wanted() || row.mass.as_ref().is_some_and(|mass| mass.key == *key)
        }
    };
    let rows = &answer.results.rows;
    let scores = if answer.is_for(name) {
        rows.iter().map(|row| Some(row.score)).collect()
    } else {
        let paths: Vec<&Path> = rows.iter().map(|row| row.path.as_path()).collect();
        score_paths(name, &paths)
    };
    let matching = rows.iter().zip(scores);
    matching
        .filter(|(row, _)| is_wanted(row))
        .filter_map(|(row, score)| Some((row, score?)))
        .collect()
}

/// The tiles of [`file_rows`], all in one group: the best one and then the others by time, the
/// newest first, but the files of one period or one mass alone all under it, in their order. For a
/// name without a word none is the best, and none is weak.
fn file_tiles(answer: &FileAnswer, asked: &Asked) -> Vec<Tile> {
    let mut files = file_rows(answer, asked);
    let one_heading = answer.one_heading();
    let best = usize::from(asked.has_word());
    if one_heading.is_none()
        && let Some(others) = files.get_mut(best..)
    {
        // For a name without a word this moves only files of an answer for another name.
        others.sort_by_key(|(row, _)| row.span);
    }
    let heading = |place: usize, row: &FileRow| match one_heading {
        Some(heading) => heading,
        None if place < best => FileHeading::Best,
        None => FileHeading::Time(answer.times.period(row.span)),
    };
    let is_weak = asked.filter == Filter::All
        && asked.has_word()
        && !files.iter().any(|(_, score)| score.is_good());
    let group = match is_weak {
        true => Group::WeakFiles,
        false => Group::Files,
    };
    let files = files.into_iter().enumerate();
    let tile = |(place, (row, score))| Tile {
        group,
        ..Tile::of_file(row, score, Some(heading(place, row)))
    };
    files.map(tile).collect()
}

/// The tiles for `asked` by `usage` at `now` (`Launcher::unix_now`), group after group: the good
/// matches of the whole text in rank order, the files of `answer`, the weak matches, but the files
/// last when none of them matches well; for a blank field the most used and then every app, or
/// every action in the order of `actions`, or the files of `answer` to go on with.
pub fn tiles(
    snapshot: &Snapshot,
    actions: &[Action],
    answer: &FileAnswer,
    usage: &Usage,
    asked: &Asked,
    now: u64,
) -> Vec<Tile> {
    let action_items: Vec<Item> = actions.iter().map(action_item).collect();
    let (apps, action_items) = match asked.filter {
        Filter::All => (&snapshot.items[..], &action_items[..]),
        Filter::Apps => (&snapshot.items[..], &[][..]),
        Filter::Actions => (&[][..], &action_items[..]),
        Filter::Files => (&[][..], &[][..]),
    };
    let items = apps.iter().chain(action_items);
    let tile = |group, item: &Item| Tile {
        group,
        key: item.key.clone(),
        title: item.title.clone(),
        kind: match action_of(&item.key, actions) {
            Some(action) if item.source == SourceId::Actions => TileKind::Action(action.clone()),
            _ => TileKind::App,
        },
        heading: None,
    };
    if !asked.is_field_blank() {
        let matches = rank::ranked(&asked.text, items, usage, now);
        let prepared = Query::new(&asked.text);
        let good = matches
            .partition_point(|item| score_prepared(&prepared, item).is_some_and(Score::is_good));
        let (good, weak) = matches.split_at(good);
        let good = good.iter().map(|item| tile(Group::Matches, item));
        let weak = weak.iter().map(|item| tile(Group::WeakMatches, item));
        let mut files = file_tiles(answer, asked);
        let is_weak = |tile: &Tile| tile.group == Group::WeakFiles;
        let weak_files = files.split_off(files.partition_point(|tile| !is_weak(tile)));
        return good.chain(files).chain(weak).chain(weak_files).collect();
    }
    if asked.filter == Filter::Actions {
        return items.map(|item| tile(Group::Actions, item)).collect();
    }
    if asked.lists_recent() {
        let recent = answer.recent.files.iter().map(|file| &file.row);
        let heading = Some(FileHeading::Recent);
        return recent
            .map(|row| Tile::of_file(row, row.score, heading))
            .collect();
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
/// `fresh` has goes behind the one before it there. Of the files, those of `fresh` exist.
pub fn in_place(
    old: &[Tile],
    fresh: Vec<Tile>,
    snapshot: &Snapshot,
    actions: &[Action],
) -> Vec<Tile> {
    let again = |tile: &Tile| {
        let (title, kind) = match tile.kind {
            TileKind::Action(_) => {
                let action = action_of(&tile.key, actions)?.clone();
                (action.title.to_string(), TileKind::Action(action))
            }
            TileKind::App => {
                let item = snapshot.items.iter().find(|item| item.key == tile.key)?;
                (item.title.clone(), TileKind::App)
            }
            TileKind::File(_) => return fresh.iter().find(|other| other.is(tile)).cloned(),
        };
        Some(Tile {
            group: tile.group,
            key: tile.key.clone(),
            title,
            kind,
            heading: None,
        })
    };
    let mut tiles: Vec<Tile> = old.iter().filter_map(again).collect();
    let mut next = 0;
    for tile in fresh {
        let place = tiles.iter().position(|other| other.is(&tile));
        let place = place.unwrap_or_else(|| {
            let follows = next > 0 && tiles[next - 1].group.joins(tile.group);
            let place = if follows {
                next
            } else {
                let first = tiles.iter().position(|other| {
                    other.group >= tile.group || next == 0 && other.group.joins(tile.group)
                });
                first.unwrap_or(tiles.len())
            };
            tiles.insert(place, tile);
            place
        });
        next = place + 1;
    }
    tiles
}

/// `old` with the files of `fresh`, the tiles of the same query and filter made again, instead of
/// its own; the apps and actions stay as they are.
pub fn with_files_of(old: &[Tile], fresh: Vec<Tile>) -> Vec<Tile> {
    let mut tiles: Vec<Tile> = old.iter().filter(|tile| !tile.is_file()).cloned().collect();
    let files: Vec<Tile> = fresh.into_iter().filter(Tile::is_file).collect();
    let group = files.first().map_or(Group::Files, |tile| tile.group);
    let place = place_of(&tiles, group);
    tiles.splice(place..place, files);
    tiles
}

/// Where the files of `group` stand among `tiles`, which have none.
fn place_of(tiles: &[Tile], group: Group) -> usize {
    let place = tiles.iter().position(|tile| tile.group > group);
    place.unwrap_or(tiles.len())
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

/// The line shown for `snapshot` when `asked` gives `tiles`; `None`: only the tiles show. While
/// there is no list of apps it shows under the tiles of actions too. During a first reading a text
/// that asks for files has its line under the tiles: under Files always, as more files may come,
/// under All until one is listed. After it a `files_head` ([`files_head`]) without a file has the
/// line of Files under it. Else `files` counts only while files alone are listed.
pub fn state_line(
    snapshot: &Snapshot,
    files: FileState,
    asked: &Asked,
    tiles: &[Tile],
    files_head: &[Row],
) -> Option<StateLine> {
    let filter = asked.filter;
    let is_reading = files == FileState::Reading && asked.asks_files();
    let has_file = tiles.iter().any(Tile::is_file);
    if filter == Filter::Files {
        return match files {
            _ if is_reading => Some(StateLine::ReadingFolders),
            _ if !tiles.is_empty() => None,
            // The card of `shows_card` stands there.
            FileState::NotSetUp | FileState::NoFolders => None,
            FileState::Off => Some(StateLine::FilesOff),
            _ if !asked.asks_files() => Some(StateLine::TypeForFiles),
            FileState::Reading | FileState::Ready => Some(StateLine::NoMatch(filter)),
        };
    }
    if filter != Filter::Actions && snapshot.scanned_at.is_none() {
        Some(match snapshot.loading {
            true => StateLine::Looking,
            false => StateLine::Failed,
        })
    } else if is_reading && !has_file {
        Some(StateLine::ReadingFolders)
    } else if !tiles.is_empty() {
        let is_bare = !files_head.is_empty() && !has_file;
        is_bare.then_some(StateLine::NoMatch(Filter::Files))
    } else if filter == Filter::Actions && asked.is_field_blank() {
        Some(StateLine::NoActions)
    } else {
        Some(StateLine::NoMatch(filter))
    }
}

/// Whether the card that offers folders to search shows with these `tiles`: under Files in the
/// place of the line, under All below everything else once the text asks for files, but only with
/// one of the `offered` folders on it and no file above it.
pub fn shows_card(files: FileState, asked: &Asked, tiles: &[Tile], offered: usize) -> bool {
    files.wants_folders()
        && match asked.filter {
            Filter::Files => tiles.is_empty(),
            Filter::All => asked.asks_files() && offered > 0 && !tiles.iter().any(Tile::is_file),
            Filter::Apps | Filter::Actions => false,
        }
}

/// Whether the button that reads the folders again stands after the filter chips.
pub fn shows_refresh(files: FileState, filter: Filter) -> bool {
    filter == Filter::Files && matches!(files, FileState::Reading | FileState::Ready)
}

/// The chosen folders that the system's privacy rules do not let be read themselves, in the order of
/// `folders`. `before` is the last answer: a folder in it stays while it is read again, but one that
/// is read for the first time, when the system may be asking the user, does not come.
pub fn refused_themselves(before: &[PathBuf], folders: &[FolderStatus]) -> Vec<PathBuf> {
    let is_refused = |status: &&FolderStatus| match status.state {
        FolderState::PrivacyRefused => true,
        FolderState::Waiting | FolderState::Reading => before.contains(&status.chosen),
        _ => false,
    };
    let refused = folders.iter().filter(is_refused);
    refused.map(|status| status.chosen.clone()).collect()
}

/// The folders the system's privacy rules did not let the last ended reading list, each once, in
/// the order of `folders`: a chosen one itself, or those below it. `before` is the last answer of
/// [`refused_themselves`].
pub fn refused_folders(before: &[PathBuf], folders: &[FolderStatus]) -> Vec<PathBuf> {
    let themselves = refused_themselves(before, folders);
    let mut all: Vec<PathBuf> = Vec::new();
    for status in folders {
        let itself = themselves
            .contains(&status.chosen)
            .then_some(&status.chosen);
        for folder in itself.into_iter().chain(&status.refused) {
            if !all.contains(folder) {
                all.push(folder.clone());
            }
        }
    }
    all
}

/// `refused` as the system's settings name them: one inside a folder of `guarded` by that folder.
/// Each once, in the order of `refused`.
pub fn named_as_guarded(refused: &[PathBuf], guarded: &[PathBuf]) -> Vec<PathBuf> {
    let mut named: Vec<PathBuf> = Vec::new();
    for folder in refused {
        let above = guarded.iter().find(|above| folder.starts_with(above));
        let folder = above.unwrap_or(folder);
        if !named.contains(folder) {
            named.push(folder.clone());
        }
    }
    named
}

/// Whether the notice about `refused`, what [`refused_folders`] gave, shows above the list:
/// wherever files are listed, whatever the text.
pub fn shows_refused(files: FileState, filter: Filter, refused: &[PathBuf]) -> bool {
    let lists_files = matches!(filter, Filter::All | Filter::Files);
    let is_on = matches!(files, FileState::Reading | FileState::Ready);
    !refused.is_empty() && lists_files && is_on
}

/// The tooltip of the button of [`shows_refresh`] and its name for assistive technology.
pub fn refresh_label(is_reading: bool) -> String {
    match is_reading {
        true => t!("launcher.section.files_reading"),
        false => t!("settings.launcher.refresh"),
    }
}

/// `line`, what [`state_line`] gave for the same arguments, but for one that says nothing was found
/// while files may still come: `answer` is not yet that for `asked`, or the folders are looked at
/// again for it (`is_looking_again`).
pub fn settled_line(
    line: Option<StateLine>,
    files: FileState,
    answer: &FileAnswer,
    asked: &Asked,
    is_looking_again: bool,
) -> Option<StateLine> {
    let answers = matches!(files, FileState::Reading | FileState::Ready);
    let is_owed = is_looking_again || !answer.is_for(&asked.name);
    let is_waiting = answers && asked.asks_files() && is_owed;
    line.filter(|line| !(is_waiting && matches!(line, StateLine::NoMatch(_))))
}

/// Whether the text about the folders stands under `line`, what [`settled_line`] gave for the same
/// arguments: only where that says that no file was found, so the two show and hide together.
pub fn shows_searched(line: Option<StateLine>, files: FileState, asked: &Asked) -> bool {
    let is_none_found = matches!(line, Some(StateLine::NoMatch(_)));
    is_none_found && files == FileState::Ready && asked.asks_files()
}

/// Whether what was understood in the text of `asked` is shown while the search has the state
/// `files`: never by an answer or by the chosen time, so that neither adds or takes the row. Under
/// All it stands with the files, so the first ones that an answer brings move it to their place.
pub fn shows_understood(asked: &Asked, files: FileState) -> bool {
    matches!(files, FileState::Reading | FileState::Ready) && asked.is_phrase()
}

/// The rows above the files among `tiles`, for [`rows`]: the name of their part of the list where
/// other matches stand there too, under it what was understood in the text, also without a file
/// ([`shows_understood`] by the state `files` of the search), and the strip of times when it has
/// bars and the search answers a click on one; and the heading of the time or mass chosen in
/// `answer` when no file is left under it, as its control leads back.
pub fn files_head(
    tiles: &[Tile],
    answer: &FileAnswer,
    asked: &Asked,
    files: FileState,
) -> Vec<Row> {
    let has_files = tiles.iter().any(Tile::is_file);
    let way_back = answer.chosen().filter(|_| !has_files);
    let is_among_all = asked.filter == Filter::All;
    let has_understood = is_among_all && shows_understood(asked, files);
    let has_part = is_among_all && (has_files || way_back.is_some());
    let name = (has_part || has_understood).then_some(Row::Heading(Group::Files));
    let answers = matches!(files, FileState::Reading | FileState::Ready);
    let has_strip = has_part && answers && !strip::bars(answer, asked).is_empty();
    name.into_iter()
        .chain(has_understood.then_some(Row::Understood))
        .chain(has_strip.then_some(Row::Strip))
        .chain(way_back.map(Row::FileHeading))
        .collect()
}

/// Where a [`files_head`] without a file stands among `tiles`, for [`rows`]: after all of them. But
/// while the files of another time or mass are awaited, where those of `answer` stood, so that a
/// click on a bar or a heading does not take the strip from under the pointer.
pub fn bare_head_place(tiles: &[Tile], answer: &FileAnswer, asked: &Asked) -> usize {
    let results = &answer.results;
    let is_other_choice = results.text == asked.name && results.only != answer.wanted();
    if !is_other_choice || results.rows.is_empty() {
        return tiles.len();
    }
    let has_good = results.rows.iter().any(|row| row.score.is_good());
    let group = match has_good || !asked.has_word() {
        true => Group::Files,
        false => Group::WeakFiles,
    };
    place_of(tiles, group)
}

/// `tiles` in rows of at most `columns`, a file always in one of its own, then the `state` line;
/// each group starts a new row, under its heading or, of files, under those of the tiles.
/// `files_head` ([`files_head`]) stands above the files; without one, before the tile `bare_at`
/// ([`bare_head_place`]).
pub fn rows(
    tiles: &[Tile],
    columns: usize,
    files_head: &[Row],
    bare_at: usize,
    state: Option<StateLine>,
) -> Vec<Row> {
    let mut rows = Vec::new();
    let add_others = |rows: &mut Vec<Row>, others: Range<usize>| {
        let mut start = others.start;
        for group in tiles[others].chunk_by(|a, b| a.group.joins(b.group)) {
            if !group[0].group.joins(Group::Matches) {
                rows.push(Row::Heading(group[0].group));
            }
            let end = start + group.len();
            while start < end {
                let next = (start + columns.max(1)).min(end);
                rows.push(Row::Tiles(start..next));
                start = next;
            }
        }
    };
    let first = tiles.iter().position(Tile::is_file);
    let mut start = first.unwrap_or(match files_head {
        [] => tiles.len(),
        _ => bare_at,
    });
    add_others(&mut rows, 0..start);
    rows.extend_from_slice(files_head);
    let files = tiles[start..].iter().take_while(|tile| tile.is_file());
    let files = &tiles[start..start + files.count()];
    for files in files.chunk_by(|a, b| a.heading == b.heading) {
        rows.extend(files[0].heading.map(Row::FileHeading));
        rows.extend((start..start + files.len()).map(Row::File));
        start += files.len();
    }
    add_others(&mut rows, start..tiles.len());
    rows.extend(state.map(Row::State));
    rows
}

/// The height of `row` of `layout` in the list, without [`row_gap`].
pub fn row_height(row: &Row, layout: Layout) -> f32 {
    match row {
        Row::Heading(_) | Row::FileHeading(_) => HEADING_HEIGHT,
        Row::Understood => CHIP_HEIGHT,
        Row::Strip => STRIP_HEIGHT,
        Row::Tiles(_) => layout.tile_height(),
        Row::File(_) => FILE_HEIGHT,
        Row::State(_) => tokens::EMPTY_STATE_HEIGHT,
        Row::Searched { lines } => searched::height(*lines),
        Row::Card { folders, lines } => card::height(*folders, *lines),
    }
}

/// The gap under `row`, which the last row of the list does not have.
pub fn row_gap(row: &Row) -> f32 {
    match row {
        Row::Tiles(_) | Row::File(_) => TILE_GAP,
        Row::Understood => tokens::GAP,
        _ => 0.0,
    }
}

/// The height of `rows` of `layout` in the list, without the gap under the last one.
pub fn rows_height(rows: &[Row], layout: Layout) -> f32 {
    let height = |row| row_height(row, layout) + row_gap(row);
    rows.iter().map(height).sum::<f32>() - rows.last().map_or(0.0, row_gap)
}

/// The rows that chips of these `widths` take in `available` points, `gap` apart, when a chip
/// that does not fit whole begins the next row; one wider than `available` has a row of its own.
pub fn chip_rows(widths: &[f32], gap: f32, available: f32) -> usize {
    let mut rows = 0;
    let mut end = f32::INFINITY;
    for width in widths {
        end += gap + width;
        if end > available {
            rows += 1;
            end = *width;
        }
    }
    rows
}

/// The section's height with these `rows` of `layout` under the search field and `chip_rows` rows
/// of chips, with the row of what was understood if it `has_understood`, with the strip of times if
/// it `has_strip`, and with the line of the microphone as `phrase` tells.
pub fn section_height(
    rows: &[Row],
    layout: Layout,
    chip_rows: usize,
    has_understood: bool,
    has_strip: bool,
    phrase: PhraseSize,
) -> f32 {
    let phrase = match phrase.lines {
        0 => 0.0,
        _ => phrase_height(phrase) + tokens::GAP,
    };
    let chips = chip_rows as f32 * (CHIP_HEIGHT + tokens::GAP);
    let understood = match has_understood {
        true => CHIP_HEIGHT + tokens::GAP,
        false => 0.0,
    };
    let strip = match has_strip {
        true => STRIP_HEIGHT + tokens::GAP,
        false => 0.0,
    };
    let above = SEARCH_HEIGHT + tokens::GAP + phrase + chips + understood + strip;
    above + rows_height(rows, layout)
}

/// What gives the line of the microphone under the search field its height.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PhraseSize {
    /// The lines of its text; 0 while it does not show.
    pub lines: usize,
    pub has_button: bool,
}

impl PhraseSize {
    /// That of a text which `wrapped` lines hold (`usize::MAX`: it cannot be shaped). Beside a
    /// button none of it is cut: it says what the button is for.
    pub fn new(wrapped: usize, has_button: bool) -> Self {
        let lines = match (wrapped, has_button) {
            (usize::MAX, true) => 1,
            (lines, true) => lines.max(1),
            (lines, false) => lines.clamp(1, PHRASE_LINES),
        };
        Self { lines, has_button }
    }
}

/// The height of the line of the microphone, without the gap under it.
pub fn phrase_height(size: PhraseSize) -> f32 {
    let text = size.lines as f32 * PHRASE_LINE_HEIGHT;
    match size.has_button {
        true => text.max(PHRASE_BUTTON_HEIGHT),
        false => text,
    }
}

/// What the row of a file shows beside the path of its folder, or what the pane beside the list
/// tells of the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileText {
    /// The name of the file; of a mass that of its folder.
    pub name: String,
    /// In words: how many files a mass has; in a row why and when a file is one to go on with; in
    /// the pane its date and size, or that it is still in the cloud.
    pub note: Option<String>,
}

impl FileText {
    /// That of `file`, the one of `tile`, in `locale`; `reason` is what
    /// [`FileAnswer::reason_of`] gives for the tile.
    pub fn of(tile: &Tile, file: &FileRow, reason: Option<(Reason, u64)>, locale: &str) -> Self {
        let Some(mass) = tile.mass() else {
            return Self {
                name: file.name.clone(),
                note: reason.map(|(reason, seconds)| reason_text(reason, seconds, locale)),
            };
        };
        let key = key!("launcher.section.files_number");
        Self {
            name: folder_name(&file.folder).into(),
            note: Some(i18n::plural_in(locale, key, mass.count as u64, &[])),
        }
    }

    /// That of `file`, the one of `tile`, in the pane; `offset` as for [`times::today`].
    ///
    /// [`times::today`]: super::times::today
    pub fn in_pane(tile: &Tile, file: &FileRow, offset: impl Fn(i64) -> i32, locale: &str) -> Self {
        if tile.mass().is_some() {
            return Self::of(tile, file, None, locale);
        }
        let note = match file.is_cloud_only {
            true => Some(i18n::text_in(
                locale,
                key!("launcher.section.in_cloud"),
                &[],
            )),
            false => {
                let date = file.time.and_then(|time| date_text(time, offset));
                let parts: Vec<String> =
                    date.into_iter().chain(file.size.map(i18n::bytes)).collect();
                (!parts.is_empty()).then(|| parts.join(" · "))
            }
        };
        Self {
            name: file.name.clone(),
            note,
        }
    }

    /// What assistive tools read.
    pub fn label(&self) -> String {
        match &self.note {
            Some(note) => format!("{}, {note}", self.name),
            None => self.name.clone(),
        }
    }
}

/// The local date of `time`, in seconds since 1970; `None` before that year.
fn date_text(time: i64, offset: impl Fn(i64) -> i32) -> Option<String> {
    let milliseconds = u64::try_from(time).ok()?.saturating_mul(1000);
    let day = calendar::local_day(milliseconds, offset(time));
    let (year, month, day) = (day >= 0).then(|| calendar::civil_from_days(day))?;
    Some(calendar::date_text(year, month, day))
}

/// That a file was opened, changed or added so many `seconds` ago, in `locale`.
fn reason_text(reason: Reason, seconds: u64, locale: &str) -> String {
    let key = match reason {
        Reason::Opened => key!("launcher.section.files_opened"),
        Reason::Changed => key!("launcher.section.files_changed"),
        Reason::Added => key!("launcher.section.files_added"),
    };
    i18n::text_in(locale, key, &[("ago", &i18n::ago_in(locale, seconds))])
}

/// The last part of the path `folder`; the whole of a root, which has no name.
fn folder_name(folder: &str) -> &str {
    let name = Path::new(folder).file_name();
    name.and_then(|name| name.to_str()).unwrap_or(folder)
}

/// The icon of the row of `file`, the one of `tile`.
pub fn row_icon(tile: &Tile, file: &FileRow) -> Lucide {
    match tile.mass() {
        Some(_) => Lucide::Folder,
        None => file_icon(file),
    }
}

/// The icon of `file`, by what its name and its entry tell.
fn file_icon(file: &FileRow) -> Lucide {
    match file.kind {
        _ if file.is_folder => Lucide::Folder,
        FileKind::Other if file.is_package => Lucide::Package,
        kind => kind_icon(kind),
    }
}

/// The icon of the files of `kind`.
pub fn kind_icon(kind: FileKind) -> Lucide {
    match kind {
        FileKind::Folder => Lucide::Folder,
        FileKind::Document => Lucide::FileText,
        FileKind::Pdf => Lucide::FileType,
        FileKind::Spreadsheet => Lucide::FileSpreadsheet,
        FileKind::Presentation => Lucide::Presentation,
        FileKind::Image => Lucide::FileImage,
        FileKind::Audio => Lucide::FileMusic,
        FileKind::Video => Lucide::FilePlay,
        FileKind::Archive => Lucide::FileArchive,
        FileKind::Code => Lucide::FileCode,
        FileKind::Other => Lucide::File,
    }
}

/// What the row of `tile` gives to a drag: the path of its file and whether that is a directory on
/// the disk, as a package is. `None` for what is not one file, for a file still in the cloud, which
/// the target would download, and while the guard holds the tile (`is_held`).
pub fn drag_offer(tile: &Tile, is_held: bool) -> Option<(PathBuf, bool)> {
    let TileKind::File(file) = &tile.kind else {
        return None;
    };
    if is_held || file.is_cloud_only || tile.mass().is_some() {
        return None;
    }
    Some((file.path.clone(), file.is_folder || file.is_package))
}

/// The microphone button's icon and what a click on it does, its tooltip and its name for
/// assistive technology; `None`: no button.
pub fn mic_button(mic: Mic) -> Option<(Lucide, String)> {
    Some(match mic {
        Mic::Absent => return None,
        Mic::NeedsSetup | Mic::SettingUp => (Lucide::Mic, mic.setup_label()?),
        Mic::Idle => (Lucide::Mic, t!("launcher.section.mic_say")),
        Mic::Listening => (Lucide::CircleStop, t!("launcher.section.mic_stop")),
        Mic::Decoding => (Lucide::Mic, t!("settings.dictation.voice_phrase_decoding")),
    })
}

/// The microphone or the button of the line under the field, as it was drawn. A press on it acts
/// only when it is released on the same one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pressed {
    Mic(Mic),
    Setup(SetupButton),
}

/// The line under the search field about a phrase: what the microphone does, else the `reason` why
/// the last phrase gave no text.
pub fn phrase_line(mic: Mic, reason: Option<&str>) -> Option<Line> {
    let (text, is_failure) = match mic {
        Mic::Absent => return None,
        Mic::Listening => (t!("settings.dictation.voice_phrase_listening"), false),
        Mic::Decoding => (t!("settings.dictation.voice_phrase_decoding"), false),
        Mic::NeedsSetup | Mic::SettingUp | Mic::Idle => (reason?.to_string(), true),
    };
    Some(Line {
        text,
        widest: None,
        spoken: None,
        detail: None,
        is_failure,
        button: None,
    })
}

/// The index in `rows` of the row that holds tile `tile`.
pub fn row_of(rows: &[Row], tile: usize) -> Option<usize> {
    rows.iter()
        .position(|row| row.tiles().is_some_and(|range| range.contains(&tile)))
}

/// Whether no tile stands above row `row` of `rows`, but perhaps headings do.
pub fn is_first_line(rows: &[Row], row: usize) -> bool {
    rows.iter().take(row).all(|above| above.tiles().is_none())
}

/// The place of tile `tile` in its row; `None` for a file, which stands under no column.
pub fn column_of(rows: &[Row], tile: usize) -> Option<usize> {
    rows.iter().find_map(|row| match row {
        Row::Tiles(range) if range.contains(&tile) => Some(tile - range.start),
        _ => None,
    })
}

/// The tile selected after `step` from tile `from`. Left and right go through the tiles in order
/// but neither to a file nor from one; up and down keep the column or take the last tile of a
/// shorter row; headings are skipped. From a file they go on in `column`, that of the last
/// selected tile that had one ([`column_of`]). At an edge, and for a `from` in no row, the
/// selection stays.
pub fn moved(rows: &[Row], from: usize, column: usize, step: Step) -> usize {
    let lines: Vec<Range<usize>> = rows.iter().filter_map(Row::tiles).collect();
    let Some(line) = lines.iter().position(|range| range.contains(&from)) else {
        return from;
    };
    let column = column_of(rows, from).unwrap_or(column);
    let to_line = |line: Option<usize>| {
        line.and_then(|line| lines.get(line))
            .map_or(from, |range| (range.start + column).min(range.end - 1))
    };
    let beside = |tile| match column_of(rows, from).and(column_of(rows, tile)) {
        Some(_) => tile,
        None => from,
    };
    match step {
        Step::Left => beside(from.saturating_sub(1)),
        Step::Right => beside(from + 1),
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

/// The `Tile::key`s to hold ([`Guard::hold_replaced`]) when the tiles `old` in `old_rows`,
/// with the one at `selected` selected, become `new` in `new_rows` ([`rows`]) without the user's doing: of the tiles the
/// user has not seen at their places, or saw there as a mass of files that is a plain file now or
/// the other way round, as a click does another thing then, and of the one a
/// [`selection_replaced`] lands on. Not to be asked for a list the user made by typing or by a
/// filter.
pub fn keys_to_hold<'a>(
    old: &[Tile],
    old_rows: &[Row],
    selected: usize,
    new: &'a [Tile],
    new_rows: &[Row],
) -> Vec<&'a str> {
    let pairs = old_rows.iter().zip(new_rows);
    let same_rows = pairs.take_while(|(old, new)| old == new).count();
    // Under the same rows, the same place in the list is the same place on the screen.
    let stays = |place: usize| {
        let row = row_of(old_rows, place);
        row == row_of(new_rows, place) && row.is_some_and(|row| row <= same_rows)
    };
    let landed = selection_replaced(old, selected, new).then(|| kept_selection(old, selected, new));
    let is_seen = |place: usize, tile: &Tile| {
        let is_same =
            |before: &Tile| before.is(tile) && before.mass().is_some() == tile.mass().is_some();
        old.get(place).is_some_and(is_same) && stays(place)
    };
    new.iter()
        .enumerate()
        .filter(|(place, tile)| landed == Some(*place) || !is_seen(*place, tile))
        .map(|(_, tile)| tile.key.as_str())
        .collect()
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
    use crate::service::files::kind::FileKind;
    use crate::service::files::search::RecentFile;
    use crate::service::fold::fold;
    use crate::service::score::score_file;
    use crate::service::tests::item;

    // Those of the module for a plain text.

    fn tiles(
        snapshot: &Snapshot,
        actions: &[Action],
        answer: &FileAnswer,
        usage: &Usage,
        filter: Filter,
        query: &str,
        now: u64,
    ) -> Vec<Tile> {
        let asked = Asked::plain(filter, query);
        super::tiles(snapshot, actions, answer, usage, &asked, now)
    }

    fn file_rows<'a>(
        answer: &'a FileAnswer,
        filter: Filter,
        query: &str,
    ) -> Vec<(&'a FileRow, Score)> {
        super::file_rows(answer, &Asked::plain(filter, query))
    }

    /// The files that stand under no heading of their own have that of their group.
    fn rows(tiles: &[Tile], columns: usize, state: Option<StateLine>) -> Vec<Row> {
        let is_bare = |tile: &Tile| tile.is_file() && tile.heading.is_none();
        let head = tiles.iter().any(is_bare);
        let head = head.then_some(Row::Heading(Group::Files));
        super::rows(tiles, columns, head.as_slice(), tiles.len(), state)
    }

    fn keys_to_hold<'a>(
        old: &[Tile],
        selected: usize,
        new: &'a [Tile],
        columns: usize,
    ) -> Vec<&'a str> {
        let (old_rows, new_rows) = (rows(old, columns, None), rows(new, columns, None));
        super::keys_to_hold(old, &old_rows, selected, new, &new_rows)
    }

    /// The rows of `tiles`, those of `answer` under `filter`, three tiles wide.
    fn rows_under(tiles: &[Tile], answer: &FileAnswer, filter: Filter) -> Vec<Row> {
        let asked = Asked::plain(filter, &answer.results.text);
        let head = files_head(tiles, answer, &asked, FileState::Ready);
        super::rows(
            tiles,
            3,
            &head,
            bare_head_place(tiles, answer, &asked),
            None,
        )
    }

    /// The line for `tiles` files under Files, else as many apps.
    fn state_line(
        snapshot: &Snapshot,
        files: FileState,
        filter: Filter,
        query: &str,
        tiles: usize,
    ) -> Option<StateLine> {
        let names = vec!["a"; tiles];
        let tiles = match filter {
            Filter::Files => shown(&[], &answer("a", &names), filter, "a"),
            _ => group(Group::Matches, &names),
        };
        super::state_line(snapshot, files, &Asked::plain(filter, query), &tiles, &[])
    }

    fn settled_line(
        line: Option<StateLine>,
        files: FileState,
        answer: &FileAnswer,
        filter: Filter,
        query: &str,
    ) -> Option<StateLine> {
        super::settled_line(line, files, answer, &Asked::plain(filter, query), false)
    }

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
                kind: TileKind::App,
                heading: None,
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
            tiles(
                snapshot,
                &[],
                &FileAnswer::default(),
                &snapshot.usage,
                Filter::All,
                query,
                100,
            )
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
                &FileAnswer::default(),
                &snapshot.usage,
                Filter::All,
                "pick",
                100,
            );
            let shown: Vec<_> = tiles
                .iter()
                .map(|tile| (tile.key.as_str(), tile.action()))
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
                &FileAnswer::default(),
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
            tiles(
                &snapshot,
                &actions,
                &FileAnswer::default(),
                &snapshot.usage,
                filter,
                query,
                100,
            )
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
                let tiles = tiles(
                    &snapshot,
                    &actions,
                    &FileAnswer::default(),
                    &snapshot.usage,
                    filter,
                    query,
                    100,
                );
                assert_eq!(tiles.len(), count, "{filter:?} {query:?}");
                let state = state_line(&snapshot, FileState::Ready, filter, query, count);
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
            tiles(
                snapshot,
                actions,
                &FileAnswer::default(),
                &snapshot.usage,
                Filter::All,
                "mute",
                100,
            )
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
        let tile = |kind| Tile {
            heading: None,
            group: Group::Matches,
            key: "a".into(),
            title: "Alpha".into(),
            kind,
        };
        for (on, word, label) in [
            (None, None, "Alpha"),
            (Some(true), Some("On"), "Alpha, On"),
            (Some(false), Some("Off"), "Alpha, Off"),
        ] {
            let tile = tile(TileKind::Action(action("a", "Alpha", on)));
            assert_eq!((tile.state_word(), tile.stays()), (word, on.is_some()));
            assert_eq!(tile.label(), label);
        }
        let app = tile(TileKind::App);
        assert_eq!((app.state_word(), app.stays()), (None, false));
        assert_eq!(app.label(), "Alpha");
    }

    #[test]
    fn a_title_gets_the_line_a_state_word_does_not_take() {
        let tile = |kind| Tile {
            heading: None,
            group: Group::All,
            key: "a".into(),
            title: "Start a timer for 5 minutes".into(),
            kind,
        };
        let lines = |kind| tile(kind).title_lines();
        for on in [true, false] {
            let toggle = TileKind::Action(action("a", "Alpha", Some(on)));
            assert_eq!(lines(toggle), 1, "and the state word");
        }
        assert_eq!(lines(TileKind::Action(action("a", "Alpha", None))), 2);
        assert_eq!(lines(TileKind::App), 2, "an app");
    }

    #[test]
    fn the_state_line_tells_no_match_from_no_actions() {
        let listed = scanned(&[item("zed", "Zed", &[])]);
        for filter in Filter::ALL {
            let no_match = Some(StateLine::NoMatch(filter));
            assert_eq!(
                state_line(&listed, FileState::Ready, filter, "qqqq", 0),
                no_match
            );
            for query in ["", "z"] {
                assert_eq!(
                    state_line(&listed, FileState::Ready, filter, query, 1),
                    None
                );
            }
        }
        for snapshot in [&listed, &Snapshot::default()] {
            for blank in ["", "  "] {
                let state = state_line(snapshot, FileState::Ready, Filter::Actions, blank, 0);
                assert_eq!(state, Some(StateLine::NoActions));
            }
        }
        let no_apps = state_line(&scanned(&[]), FileState::Ready, Filter::Apps, "", 0);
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
        for chip_rows in [1, 2, 3] {
            let chips = chip_rows as f32 * (CHIP_HEIGHT + tokens::GAP);
            let head = SEARCH_HEIGHT + tokens::GAP + chips;
            assert_eq!(
                section_height(
                    std::slice::from_ref(&state),
                    Layout::Grid,
                    chip_rows,
                    false,
                    false,
                    PhraseSize::default()
                ),
                head + tokens::EMPTY_STATE_HEIGHT
            );
            assert_eq!(
                section_height(
                    &home,
                    Layout::Grid,
                    chip_rows,
                    false,
                    false,
                    PhraseSize::default()
                ),
                head + rows_height(&home, Layout::Grid)
            );
        }
        assert_eq!(
            rows_height(&[Row::Tiles(0..2), state], Layout::Grid),
            TILE_HEIGHT + TILE_GAP + tokens::EMPTY_STATE_HEIGHT,
            "the gap stays above a state line"
        );
    }

    #[test]
    fn chips_wrap_whole_where_the_next_does_not_fit() {
        for (widths, available, rows) in [
            (&[][..], 100.0, 0),
            (&[40.0], 100.0, 1),
            (&[40.0], 40.0, 1),
            (&[140.0], 100.0, 1),
            (&[46.0, 46.0], 100.0, 1),
            (&[46.0, 47.0], 100.0, 2),
            (&[20.0, 140.0, 20.0], 100.0, 3),
            (&[60.0, 60.0, 32.0], 100.0, 2),
            (&[60.0, 32.0, 60.0, 32.0], 100.0, 2),
            (&[60.0, 60.0, 60.0, 60.0, 10.0], 100.0, 4),
            (&[10.0; 6], 100.0, 1),
            (&[10.0; 7], 100.0, 2),
        ] {
            assert_eq!(
                chip_rows(widths, 8.0, available),
                rows,
                "{widths:?} in {available}"
            );
        }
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
            assert_eq!(moved(&rows, from, 0, Step::Up), up, "up from {from}");
            assert_eq!(moved(&rows, from, 0, Step::Down), down, "down from {from}");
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
            assert_eq!(moved(&rows, from, 0, Step::Left), left, "left of {from}");
            assert_eq!(moved(&rows, from, 0, Step::Right), right, "right of {from}");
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
            assert_eq!(moved(&rows, from, 0, Step::Up), up, "up from {from}");
            assert_eq!(moved(&rows, from, 0, Step::Down), down, "down from {from}");
        }
    }

    #[test]
    fn the_selection_stays_with_no_tile_one_tile_or_an_unknown_one() {
        let one = rows(&group(Group::Matches, &["a"]), 3, None);
        for step in STEPS {
            assert_eq!(moved(&[], 0, 0, step), 0);
            assert_eq!(moved(&one, 0, 0, step), 0);
            assert_eq!(moved(&one, 5, 0, step), 5, "in no row");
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
        assert_eq!(
            moved(&state, 0, 0, Step::Down),
            0,
            "nothing to select there"
        );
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
        guard.hold_replaced(["a"], start);
        assert!(guard.holds("a", at(599)) && !guard.holds("a", at(600)));
        assert!(!guard.holds("b", start), "only what it was given");
        guard.release_replaced();
        assert!(!guard.holds("a", start));

        guard.hold("a", start);
        guard.hold_replaced(["a", "b"], at(100));
        assert!(guard.holds("b", at(100)));
        guard.release_replaced();
        assert!(guard.holds("a", at(100)) && !guard.holds("b", at(100)));

        guard.hold_every(at(200));
        guard.hold_replaced(["b"], at(300));
        assert!(guard.holds("b", at(899)), "the later of the two");
        guard.release_replaced();
        assert!(guard.holds("b", at(799)) && !guard.holds("b", at(800)));
    }

    #[test]
    fn a_second_change_of_the_list_leaves_the_holds_of_the_first() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut guard = Guard::default();
        guard.hold_replaced(["x"], start);
        guard.hold_replaced(["y"], at(100));
        guard.hold_replaced([], at(200));
        assert!(guard.holds("x", at(599)) && !guard.holds("x", at(600)));
        assert!(guard.holds("y", at(699)) && !guard.holds("y", at(700)));

        guard.hold_replaced(["y"], at(500));
        assert!(guard.holds("y", at(1099)), "held again from the later time");
        assert!(!guard.holds("y", at(1100)));
        guard.hold_replaced(["z"], at(1100));
        assert_eq!(guard.replaced.len(), 1, "what ended is dropped");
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
    fn the_refresh_button_shows_for_files_in_folders_and_tells_of_the_reading() {
        use FileState::*;
        for files in [NotSetUp, Off, NoFolders, Reading, Ready] {
            for filter in Filter::ALL {
                let expected = filter == Filter::Files && matches!(files, Reading | Ready);
                assert_eq!(
                    shows_refresh(files, filter),
                    expected,
                    "{files:?} {filter:?}"
                );
            }
        }
        assert_eq!(refresh_label(false), "Refresh");
        assert_eq!(refresh_label(true), "Reading your folders…");
    }

    #[test]
    fn the_refused_folders_keep_their_order_and_stay_while_they_are_read_again() {
        use FolderState::*;
        let folders = |states: &[(&str, FolderState)]| -> Vec<FolderStatus> {
            let status = |(chosen, state): &(&str, FolderState)| FolderStatus {
                chosen: chosen.into(),
                state: state.clone(),
                entries: 0,
                cut: false,
                added: 0,
                is_in_index: false,
                is_still_refused: false,
                refused: Vec::new(),
            };
            states.iter().map(status).collect()
        };
        let first = folders(&[
            ("/c", PrivacyRefused),
            ("/b", Ready),
            ("/a", PrivacyRefused),
        ]);
        let refused = refused_folders(&[], &first);
        assert_eq!(refused, [PathBuf::from("/c"), "/a".into()]);

        let again = folders(&[("/c", Reading), ("/b", Reading), ("/a", Waiting)]);
        assert_eq!(refused_folders(&refused, &again), refused);
        assert!(refused_folders(&[], &again).is_empty(), "a first reading");
        let others = [Ready, Stopped, NoRights, NotConnected, NotAnswering];
        for state in others.into_iter().chain([NotAFolder, NotDownloaded]) {
            let after = folders(&[("/c", state)]);
            assert!(refused_folders(&refused, &after).is_empty(), "{after:?}");
        }
    }

    #[test]
    fn the_refused_folders_below_a_chosen_one_come_in_its_place_and_each_once() {
        use FolderState::*;
        let status = |chosen: &str, state: FolderState, refused: &[&str]| FolderStatus {
            chosen: chosen.into(),
            state,
            entries: 0,
            cut: false,
            added: 0,
            is_in_index: false,
            is_still_refused: false,
            refused: refused.iter().map(PathBuf::from).collect(),
        };
        for state in [Ready, Waiting, Reading, NotConnected] {
            let folders = [
                status("/c", PrivacyRefused, &[]),
                status("/h", state, &["/h/Desktop", "/h/Documents"]),
                status("/a", PrivacyRefused, &[]),
                status("/h/Desktop", PrivacyRefused, &[]),
                status("/i", Ready, &["/h/Documents", "/i/Downloads"]),
            ];
            let expected = ["/c", "/h/Desktop", "/h/Documents", "/a", "/i/Downloads"];
            let refused = refused_folders(&[], &folders);
            assert_eq!(refused, expected.map(PathBuf::from), "{folders:?}");
        }
    }

    #[test]
    fn a_first_reading_is_not_refused_because_another_folder_named_it() {
        use FolderState::*;
        let status = |chosen: &str, state: FolderState, refused: &[&str]| FolderStatus {
            chosen: chosen.into(),
            state,
            entries: 0,
            cut: false,
            added: 0,
            is_in_index: false,
            is_still_refused: false,
            refused: refused.iter().map(PathBuf::from).collect(),
        };
        let above = [status("/h", Ready, &["/h/Desktop"])];
        let before = refused_themselves(&[], &above);
        for state in [Waiting, Reading] {
            let alone = [status("/h/Desktop", state, &[])];
            assert!(refused_folders(&before, &alone).is_empty(), "{alone:?}");
            assert!(refused_themselves(&before, &alone).is_empty(), "{alone:?}");
        }
    }

    #[test]
    fn the_notice_about_refused_folders_shows_where_files_are_listed_with_the_search_on() {
        use FileState::*;
        let refused = [PathBuf::from("/a")];
        for filter in Filter::ALL {
            for files in [NotSetUp, Off, NoFolders, Reading, Ready] {
                let lists_files = matches!(filter, Filter::All | Filter::Files);
                let expected = lists_files && matches!(files, Reading | Ready);
                assert_eq!(shows_refused(files, filter, &refused), expected);
                assert!(!shows_refused(files, filter, &[]));
            }
        }
    }

    #[test]
    fn each_microphone_state_has_its_button_and_its_line() {
        let listening = Some("Listening… Click to stop");
        let decoding = "Recognizing the phrase…";
        for (mic, button, line, line_after_failure) in [
            (Mic::Absent, None, None, None),
            (
                Mic::NeedsSetup,
                Some((Lucide::Mic, "Speech model is not downloaded")),
                None,
                Some("why"),
            ),
            (
                Mic::SettingUp,
                Some((Lucide::Mic, "Downloading the speech model")),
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
            let text = |line: Option<Line>| line.map(|line| line.text);
            assert_eq!(text(phrase_line(mic, None)).as_deref(), line, "{mic:?}");
            let after = phrase_line(mic, Some("why"));
            let is_failure = after.as_ref().is_some_and(|line| line.is_failure);
            assert_eq!(is_failure, line_after_failure == Some("why"), "{mic:?}");
            assert_eq!(text(after).as_deref(), line_after_failure, "{mic:?}");
        }
    }

    #[test]
    fn the_strip_and_what_was_understood_add_their_heights_and_one_gap_each() {
        for rows in [vec![], vec![Row::Heading(Group::Files), Row::File(0)]] {
            for phrase in [PhraseSize::default(), PhraseSize::new(2, true)] {
                let height = |has_understood, has_strip| {
                    let layout = Layout::List;
                    section_height(&rows, layout, 1, has_understood, has_strip, phrase)
                };
                for other in [false, true] {
                    let strip = height(other, true) - height(other, false);
                    assert_eq!(strip, STRIP_HEIGHT + tokens::GAP);
                    let understood = height(true, other) - height(false, other);
                    assert_eq!(understood, CHIP_HEIGHT + tokens::GAP);
                }
            }
        }
    }

    #[test]
    fn the_phrases_text_adds_its_lines_and_one_gap() {
        for rows in [vec![], vec![Row::Heading(Group::All), Row::Tiles(0..1)]] {
            let height = |size| section_height(&rows, Layout::Grid, 1, false, false, size);
            for (lines, has_button, expected) in [
                (1, false, PHRASE_LINE_HEIGHT),
                (2, false, 2.0 * PHRASE_LINE_HEIGHT),
                (1, true, PHRASE_BUTTON_HEIGHT),
                (2, true, 2.0 * PHRASE_LINE_HEIGHT),
                (5, true, 5.0 * PHRASE_LINE_HEIGHT),
            ] {
                let size = PhraseSize { lines, has_button };
                let more = height(size) - height(PhraseSize::default());
                assert_eq!(more, expected + tokens::GAP, "{size:?}");
            }
        }
    }

    #[test]
    fn only_a_text_without_a_button_is_cut() {
        for (wrapped, alone, beside_button) in [
            (0, 1, 1),
            (1, 1, 1),
            (2, 2, 2),
            (3, 2, 3),
            (usize::MAX, 2, 1),
        ] {
            assert_eq!(PhraseSize::new(wrapped, false).lines, alone, "{wrapped}");
            assert_eq!(
                PhraseSize::new(wrapped, true).lines,
                beside_button,
                "{wrapped}"
            );
        }
    }

    /// The file `/d/<name>` as the search gives it for `text`.
    fn file(name: &str, text: &str) -> FileRow {
        let (query, folded) = (Query::new(text), fold(name));
        let found = |typos| score_file(&query, &folded, typos);
        FileRow {
            path: format!("/d/{name}").into(),
            name: name.into(),
            folder: "/d".into(),
            kind: FileKind::Other,
            is_folder: false,
            is_package: false,
            is_cloud_only: false,
            modified: Some(1),
            created: None,
            time: Some(1),
            span: 0,
            size: Some(2),
            score: found(false).or_else(|| found(true)).expect("a match"),
            used: None,
            mass: None,
        }
    }

    fn file_tile(row: &FileRow) -> Tile {
        Tile::of_file(row, row.score, None)
    }

    /// The answer to the newest request, which was for `text`.
    fn answer(text: &str, names: &[&str]) -> FileAnswer {
        let results = FileResults {
            generation: 7,
            text: text.into(),
            rows: names.iter().map(|name| file(name, text)).collect(),
            counts: vec![names.len()],
            ..FileResults::default()
        };
        FileAnswer {
            results: Arc::new(results),
            newest: 7,
            ..FileAnswer::default()
        }
    }

    fn shown(items: &[Item], answer: &FileAnswer, filter: Filter, query: &str) -> Vec<Tile> {
        let actions = [action("report", "Report a bug", None)];
        let snapshot = scanned(items);
        tiles(
            &snapshot,
            &actions,
            answer,
            &snapshot.usage,
            filter,
            query,
            100,
        )
    }

    fn titles(tiles: &[Tile]) -> Vec<&str> {
        tiles.iter().map(|tile| tile.title.as_str()).collect()
    }

    const REPORTS: [&str; 7] = [
        "report", "report 1", "report 2", "report 3", "report 4", "report 5", "report 6",
    ];

    /// Two good matches of "report", two files and four weak matches.
    fn mixed() -> Vec<Tile> {
        let mut tiles = group(Group::Matches, &["a", "b", "c"]);
        tiles.extend(["x", "y"].map(|name| file_tile(&file(name, name))));
        tiles.extend(group(Group::WeakMatches, &["d", "e", "f", "g"]));
        tiles
    }

    #[test]
    fn among_all_matches_every_good_file_stands_between_the_good_and_the_weak() {
        let items = [
            item("typo", "Repotr", &[]),
            item("scattered", "Red pepper port", &[]),
            item("inside", "My xreport", &[]),
            item("other", "Zed", &[]),
        ];
        let found = answer("report", &REPORTS);
        let all = shown(&items, &found, Filter::All, "report");
        let mut expected = vec!["Report a bug", "My xreport"];
        expected.extend(REPORTS);
        expected.extend(["Red pepper port", "Repotr"]);
        assert_eq!(titles(&all), expected);
        let groups: Vec<Group> = all.iter().map(|tile| tile.group).collect();
        assert!(groups.is_sorted());
        assert_eq!(groups[1..3], [Group::Matches, Group::Files]);
        assert_eq!(groups[8..10], [Group::Files, Group::WeakMatches]);
        let TileKind::File(row) = &all[2].kind else {
            panic!("no file: {:?}", all[2])
        };
        assert_eq!(**row, found.results.rows[0]);

        let with_a_weak_one = answer("report", &["repotr.txt", "a report"]);
        assert!(!with_a_weak_one.results.rows[0].score.is_good());
        let all = shown(&items[1..2], &with_a_weak_one, Filter::All, "report");
        let whole = ["Report a bug", "repotr.txt", "a report", "Red pepper port"];
        assert_eq!(titles(&all), whole, "never split");
    }

    #[test]
    fn files_that_all_match_weakly_stand_behind_the_weak_apps_and_move_none() {
        let items = [item("scattered", "Red pepper port", &[])];
        let weak = answer("report", &["repotr.txt", "my repotr"]);
        let list = |answer: &FileAnswer| shown(&items, answer, Filter::All, "report");
        let apps = ["Report a bug", "Red pepper port"];
        let without = list(&answer("report", &[]));
        assert_eq!(titles(&without), apps);
        let all = list(&weak);
        assert_eq!(titles(&all), [apps[0], apps[1], "repotr.txt", "my repotr"]);
        assert_eq!(with_files_of(&without, all.clone()), all);
        let held = keys_to_hold(&without, 0, &all, 3);
        assert_eq!(held, [&all[2].key, &all[3].key], "the files alone");
        let expected = [
            Row::Tiles(0..2),
            Row::Heading(Group::Files),
            Row::Strip,
            BEST,
            Row::File(2),
        ];
        assert_eq!(rows_under(&all, &weak, Filter::All)[..5], expected);

        // The good ones of the next answer go before the weak app, and each file is still itself.
        let good = list(&answer("report", &["report", "repotr.txt"]));
        let joined = with_files_of(&all, good.clone());
        assert_eq!(joined, good);
        assert_eq!(titles(&good), [apps[0], "report", "repotr.txt", apps[1]]);
        assert_eq!(good[kept_selection(&all, 2, &good)].title, "repotr.txt");
        assert_eq!(with_files_of(&good, all.clone()), all);

        let files = shown(&items, &weak, Filter::Files, "report");
        assert_eq!(titles(&files), ["repotr.txt", "my repotr"]);
    }

    #[test]
    fn a_plain_text_is_the_name_asked_for_as_it_is() {
        let times = dated(&[]).times;
        for (text, asks, has_word) in [
            ("", false, false),
            ("  ", false, false),
            ("+-", false, true),
            ("-/", false, false),
            ("//", false, false),
            ("report", true, true),
            ("  the  invoice ", true, true),
            ("\"pdf\" report", true, true),
            ("«за вчора»", true, true),
            ("«за вчора» звіт", true, true),
            ("\"yesterday\"", true, true),
            ("report from me", true, true),
            (" pdf ", true, true),
        ] {
            let asked = Asked::new(Filter::Files, text, &times);
            assert_eq!(asked, Asked::plain(Filter::Files, text), "{text:?}");
            assert_eq!(
                (&*asked.name, &asked.kind, &asked.time),
                (text, &None, &None)
            );
            assert_eq!(asked.asks_files(), asks, "{text:?}");
            assert_eq!(asked.has_word(), has_word, "{text:?}");
            assert_eq!(asked.lists_recent(), text.trim().is_empty(), "{text:?}");
        }
    }

    #[test]
    fn a_phrase_asks_for_files_also_without_a_name() {
        let times = dated(&[]).times;
        let pdf = |range| {
            Some(Found {
                value: FileKind::Pdf,
                range,
            })
        };
        let yesterday = |range| {
            Some(Found {
                value: Named {
                    name: crate::ui::times::Name::Period(Period::Yesterday),
                    between: None,
                },
                range,
            })
        };
        for (text, name, kind, time) in [
            ("pdf about the invoice", "invoice", pdf(0..3), None),
            ("all pdf", "", pdf(4..7), None),
            ("files from yesterday", "", None, yesterday(11..20)),
            ("yesterday pdf +", "", pdf(10..13), yesterday(0..9)),
        ] {
            let asked = Asked::new(Filter::Files, text, &times);
            assert_eq!(
                (&*asked.name, &asked.kind, &asked.time),
                (name, &kind, &time)
            );
            assert_eq!(asked.has_word(), !name.is_empty(), "{text}");
            assert!(asked.asks_files() && !asked.lists_recent(), "{text}");
        }
    }

    #[test]
    fn words_in_quotes_ask_for_a_name_without_glue() {
        let times = dated(&[]).times;
        for (text, name) in [
            ("report from \"yesterday\"", "report yesterday"),
            ("all \"pdf\"", "pdf"),
            ("files from \"yesterday\"", "yesterday"),
            ("the 2\" pipe", "2 pipe"),
        ] {
            let asked = Asked::new(Filter::Files, text, &times);
            assert_eq!((&*asked.text, &*asked.name), (text, name));
            assert_eq!((&asked.kind, &asked.time), (&None, &None), "{text}");
            assert!(asked.asks_files(), "{text}");
            let all = Asked::new(Filter::All, text, &times);
            assert_eq!((&*all.text, &*all.name), (text, name));
        }
    }

    #[test]
    fn a_phrase_asks_for_the_same_files_under_all_as_under_files() {
        let times = dated(&[]).times;
        for text in ["pdf report", "all pdf", "files from yesterday", "a pdf"] {
            let all = Asked::new(Filter::All, text, &times);
            assert!(all.kind.is_some() || all.time.is_some(), "{text}");
            assert!(all.asks_files(), "{text}");
            let filter = Filter::Files;
            let files = Asked::new(filter, text, &times);
            assert_eq!(Asked { filter, ..all }, files, "{text}");
        }
        for word in ["photos", "yesterday", "pdf"] {
            let all = Asked::new(Filter::All, word, &times);
            assert_eq!(all, Asked::plain(Filter::All, word));
        }
    }

    #[test]
    fn under_apps_and_actions_a_phrase_is_a_plain_text() {
        let times = dated(&[]).times;
        let items = [
            item("viewer", "PDF Report", &[]),
            item("other", "Report", &[]),
        ];
        let snapshot = scanned(&items);
        for filter in [Filter::Apps, Filter::Actions] {
            for text in ["pdf report", "all pdf", "files from yesterday"] {
                let asked = Asked::new(filter, text, &times);
                assert_eq!(asked, Asked::plain(filter, text), "{filter:?} {text}");
                assert!(!asked.asks_files());
            }
            let asked = Asked::new(filter, "pdf report", &times);
            let answer = FileAnswer::default();
            let tiles = super::tiles(&snapshot, &[], &answer, &snapshot.usage, &asked, 100);
            let expected: &[&str] = match filter {
                Filter::Actions => &[],
                _ => &["viewer"],
            };
            assert_eq!(keys(&tiles), expected, "{filter:?}");
        }
    }

    /// The tiles under All for the phrase `text` over `items`, with the files `names` as its
    /// answer.
    fn shown_for_phrase(items: &[Item], text: &str, names: &[&str]) -> Vec<Tile> {
        let times = dated(&[]).times;
        let asked = Asked::new(Filter::All, text, &times);
        let kind = asked.kind.as_ref().map(|kind| kind.value);
        assert!(kind.is_some(), "{text}");
        let found = answer(&asked.name, names);
        let results = FileResults {
            kind,
            spans: times.spans().clone(),
            ..(*found.results).clone()
        };
        let answer = FileAnswer {
            results: Arc::new(results),
            kind,
            times,
            ..found
        };
        let snapshot = scanned(items);
        super::tiles(&snapshot, &[], &answer, &snapshot.usage, &asked, 100)
    }

    #[test]
    fn apps_match_a_phrase_by_its_whole_text() {
        let titles_of_apps = [
            "Microsoft Excel",
            "Microsoft Word",
            "Google Slides",
            "Google Chrome",
            "Visual Studio Code",
            "PowerPoint",
            "Photo Booth",
        ];
        let items = titles_of_apps.map(|title| item(title, title, &[]));
        for (text, app, file) in [
            ("microsoft excel", "Microsoft Excel", "microsoft.xlsx"),
            ("google slides", "Google Slides", "google.odp"),
            (
                "visual studio code",
                "Visual Studio Code",
                "visual studio.rs",
            ),
            ("power point", "PowerPoint", "talk.odp"),
            ("photo booth", "Photo Booth", "booth.png"),
        ] {
            let tiles = shown_for_phrase(&items, text, &[file]);
            assert_eq!(titles(&tiles), [app, file], "{text}");
            assert_eq!(tiles[0].group, Group::Matches, "{text}");
        }
    }

    #[test]
    fn files_of_a_phrase_without_a_name_stand_above_the_weak_apps() {
        let text = "pdf from yesterday";
        let weak = item("weak", "Paid off from yesterday", &[]);
        let score = score_prepared(&Query::new(text), &weak);
        assert!(score.is_some_and(|score| !score.is_good()));
        let tiles = shown_for_phrase(&[weak], text, &["Invoice.pdf", "Plan.pdf"]);
        let expected = ["Invoice.pdf", "Plan.pdf", "Paid off from yesterday"];
        assert_eq!(titles(&tiles), expected);
        let groups = tiles.iter().map(|tile| tile.group).collect::<Vec<_>>();
        assert_eq!(groups, [Group::Files, Group::Files, Group::WeakMatches]);
    }

    #[test]
    fn a_text_asks_for_files_from_its_filters_number_of_letters() {
        for (text, all, files) in [
            ("", false, false),
            ("  ", false, false),
            ("+-", false, false),
            ("a", false, true),
            (" a ", false, true),
            ("я", false, true),
            ("a+", false, true),
            ("ab", true, true),
            ("ящ", true, true),
            ("a 1", true, true),
        ] {
            let asks = |filter| Asked::plain(filter, text).asks_files();
            assert_eq!(asks(Filter::All), all, "{text:?}");
            assert_eq!(asks(Filter::Files), files, "{text:?}");
            assert!(!asks(Filter::Apps), "{text:?}");
            assert!(!asks(Filter::Actions), "{text:?}");
        }
        for (text, count) in [("r", 0), ("от", 1), ("re", 1)] {
            let name = format!("{text}.txt");
            let found = answer(text, &[&name]);
            assert_eq!(shown(&[], &found, Filter::Files, text).len(), 1);
            let all = shown(&[], &found, Filter::All, text);
            let files = all.iter().filter(|tile| tile.group == Group::Files);
            assert_eq!(files.count(), count, "{text}");
        }
    }

    #[test]
    fn each_filter_but_files_and_all_shows_no_file_and_files_shows_them_all() {
        let items = [item("report", "Report", &[])];
        let names = ["report 9", "repotr", "report"];
        let found = answer("report", &names);
        let files = shown(&items, &found, Filter::Files, "report");
        assert_eq!(titles(&files), names, "in the order of the answer");
        assert!(files.iter().all(|tile| tile.group == Group::Files));
        let many = answer("report", &REPORTS);
        assert_eq!(shown(&items, &many, Filter::Files, "report").len(), 7);
        for (filter, expected) in [
            (Filter::Apps, ["Report"]),
            (Filter::Actions, ["Report a bug"]),
        ] {
            let tiles = shown(&items, &found, filter, "report");
            assert_eq!(titles(&tiles), expected, "{filter:?}");
        }
        for filter in Filter::ALL {
            let blank = shown(&items, &answer("", &[]), filter, "");
            assert!(blank.iter().all(|tile| tile.group != Group::Files));
        }
    }

    /// `answer` after a newer request, whose own answer is still on its way.
    fn outdated(answer: FileAnswer) -> FileAnswer {
        FileAnswer {
            newest: answer.newest + 1,
            ..answer
        }
    }

    /// The titles of the files among `tiles`.
    fn file_titles(tiles: &[Tile]) -> Vec<&str> {
        let files = tiles.iter().filter(|tile| tile.is_file());
        files.map(|tile| tile.title.as_str()).collect()
    }

    #[test]
    fn until_the_new_answer_comes_the_old_files_that_still_match_stay() {
        let names = [
            "repo z", "reply", "my repo", "report 3", "repair", "xrepo", "report 1", "report 2",
        ];
        let kept = [
            "repo z", "my repo", "report 3", "xrepo", "report 1", "report 2",
        ];
        let old = answer("rep", &names);
        // The next text may be typed before or after it is asked for.
        for late in [old.clone(), outdated(old.clone())] {
            let files = shown(&[], &late, Filter::Files, "repo");
            assert_eq!(file_titles(&files), kept, "in the old order");
            let all = shown(&[], &late, Filter::All, "repo");
            assert_eq!(file_titles(&all), kept);
            for tile in &files {
                let TileKind::File(row) = &tile.kind else {
                    panic!("no file: {tile:?}")
                };
                assert_eq!(**row, file(&row.name, "repo"), "scored for the new text");
            }
            for filter in [Filter::Apps, Filter::Actions] {
                assert!(file_titles(&shown(&[], &late, filter, "repo")).is_empty());
            }
            assert!(file_titles(&shown(&[], &late, Filter::All, "r")).is_empty());
            for none in ["", " ", "zzz"] {
                let files = shown(&[], &late, Filter::Files, none);
                assert!(files.is_empty(), "{none:?}");
            }
        }
        let same_text = shown(&[], &outdated(old), Filter::Files, "rep");
        assert_eq!(file_titles(&same_text), names, "asked again");

        let new = answer("repo", &["repo", "report 1", "my repo"]);
        for filter in [Filter::All, Filter::Files] {
            let tiles = shown(&[], &new, filter, "repo");
            assert_eq!(file_titles(&tiles), ["repo", "report 1", "my repo"]);
        }
    }

    #[test]
    fn a_kept_file_that_matches_the_new_text_weakly_stays() {
        let mut old = answer("rep", &["report", "reply"]);
        assert!(old.results.rows.iter().all(|row| row.score.is_good()));
        old = outdated(old);
        let files = |filter, query| {
            let tiles = shown(&[], &old, filter, query);
            file_titles(&tiles).join(", ")
        };
        assert_eq!(files(Filter::Files, "repotr"), "report");
        assert_eq!(files(Filter::All, "repotr"), "report");
        assert_eq!(files(Filter::All, "report"), "report");

        // The other way round: weak for the old text, good for the new one.
        let weak = outdated(answer("repotr", &["report"]));
        assert_eq!(
            file_titles(&shown(&[], &weak, Filter::All, "report")),
            ["report"]
        );
    }

    #[test]
    fn files_of_other_spans_or_another_choice_are_not_shown_as_the_wanted_ones() {
        let made = answer("rep", &["report", "reply"]);
        let times = Times::at(9, |_| 0);
        let mut cut = made.clone();
        cut.times = times.clone();
        let mut chosen = made.clone();
        chosen.only = Some(Period::NoDate);
        for other in [&cut, &chosen] {
            assert!(made.is_for("rep") && !other.is_for("rep"));
            for late in [other.clone(), outdated(other.clone())] {
                // The old files match this text too.
                assert!(file_rows(&late, Filter::Files, "repo").is_empty());
            }
        }
        assert!(file_rows(&outdated(cut.clone()), Filter::Files, "rep").is_empty());

        let results = Arc::make_mut(&mut cut.results);
        (results.spans, results.only) = (times.spans().clone(), Some(Only::Span(1)));
        results.rows.iter_mut().for_each(|row| row.span = 1);
        assert!(!cut.is_for("rep"), "all are wanted");
        cut.only = Some(times.period(0));
        assert!(!cut.is_for("rep"), "another span");
        cut.only = Some(times.period(1));
        assert!(cut.is_for("rep"));
        assert_eq!(file_rows(&outdated(cut), Filter::Files, "repo").len(), 1);
    }

    #[test]
    fn files_of_an_answer_for_another_kind_are_never_shown() {
        let pdf = Some(FileKind::Pdf);
        let heading = FileHeading::Time(Period::PastWeek);
        let of_kind = |made, wanted| {
            let mut answer = dated(&DATED);
            Arc::make_mut(&mut answer.results).kind = made;
            answer.kind = wanted;
            answer
        };
        for (made, wanted) in [
            (None, None),
            (pdf, pdf),
            (None, pdf),
            (pdf, None),
            (Some(FileKind::Image), pdf),
        ] {
            let is_same = made == wanted;
            let answer = of_kind(made, wanted);
            let what = format!("made for {made:?}, wanted {wanted:?}");
            assert_eq!(answer.is_for("report"), is_same, "{what}");
            assert_eq!(answer.is_of_wanted(), is_same, "{what}");
            // Another text, and the same one asked again.
            for query in ["repor", "report"] {
                let late = outdated(answer.clone());
                let rows = file_rows(&late, Filter::Files, query);
                assert_eq!(rows.is_empty(), !is_same, "{what}");
            }

            let other_choice = wanting(&answer, Some(Period::PastWeek));
            assert_eq!(other_choice.is_of_other_choice("report"), is_same, "{what}");
            let rows = file_rows(&other_choice, Filter::Files, "report");
            assert_eq!(rows.len(), if is_same { 2 } else { 0 }, "{what}");
            let count = other_choice.count("report", heading);
            assert_eq!(count, is_same.then_some(102), "{what}");
        }
    }

    #[test]
    fn files_of_an_answer_for_another_stretch_of_time_are_never_shown() {
        let week = Some(Between { first: 5, last: 9 });
        let month = Some(Between { first: 1, last: 9 });
        let heading = FileHeading::Time(Period::PastWeek);
        for (made, wanted) in [
            (None, None),
            (week, week),
            (None, week),
            (week, None),
            (month, week),
        ] {
            let is_same = made == wanted;
            let mut answer = dated(&DATED);
            Arc::make_mut(&mut answer.results).between = made;
            answer.between = wanted;
            let what = format!("made for {made:?}, wanted {wanted:?}");
            assert_eq!(answer.is_for("report"), is_same, "{what}");
            // Another text, and the same one asked again.
            for query in ["repor", "report"] {
                let late = outdated(answer.clone());
                let rows = file_rows(&late, Filter::Files, query);
                assert_eq!(rows.is_empty(), !is_same, "{what}");
            }

            let other_choice = wanting(&answer, Some(Period::PastWeek));
            let rows = file_rows(&other_choice, Filter::Files, "report");
            assert_eq!(rows.len(), if is_same { 2 } else { 0 }, "{what}");
            let count = other_choice.count("report", heading);
            assert_eq!(count, is_same.then_some(102), "{what}");
        }
    }

    #[test]
    fn a_kept_file_is_found_by_its_folders_too() {
        let mut old = answer("rep", &["report 1", "report 2"]);
        Arc::make_mut(&mut old.results).rows[1].path = "/work/report 2".into();
        let tiles = shown(&[], &outdated(old), Filter::Files, "work/rep");
        assert_eq!(titles(&tiles), ["report 2"]);
    }

    #[test]
    fn a_selected_kept_file_stays_selected_when_the_new_answer_comes() {
        let late = outdated(answer(
            "rep",
            &["report 1", "reply", "report 2", "report 3"],
        ));
        let old = shown(&[], &late, Filter::Files, "repo");
        assert_eq!(titles(&old), ["report 1", "report 2", "report 3"]);
        let found = answer("repo", &["repo", "report 3", "report 2"]);
        let new = shown(&[], &found, Filter::Files, "repo");
        assert_eq!(kept_selection(&old, 1, &new), 2, "report 2");
        assert!(!selection_replaced(&old, 1, &new));
        assert_eq!(
            keys_to_hold(&old, 1, &new, 1),
            [&new[0].key, &new[1].key, &new[2].key],
            "one came, two moved"
        );

        let placed = in_place(&old, new, &scanned(&[]), &[]);
        assert_eq!(titles(&placed), ["repo", "report 2", "report 3"]);
        assert_eq!(placed[kept_selection(&old, 1, &placed)].title, "report 2");

        let gone = shown(&[], &answer("repo", &["repo"]), Filter::Files, "repo");
        assert!(selection_replaced(&old, 1, &gone));
    }

    #[test]
    fn nothing_is_said_to_be_missing_before_the_answer_for_the_text_is_in() {
        use FileState::*;
        let listed = scanned(&[]);
        let line = |snapshot, files, answer, filter, query| {
            let line = state_line(snapshot, files, filter, query, 0);
            settled_line(line, files, answer, filter, query)
        };
        let empty = answer("repo", &[]);
        let late = [
            FileAnswer::default(),
            answer("rep", &[]),
            outdated(empty.clone()),
        ];
        for filter in [Filter::All, Filter::Files] {
            let no_match = Some(StateLine::NoMatch(filter));
            let in_time = line(&listed, Ready, &empty, filter, "repo");
            assert_eq!(in_time, no_match, "{filter:?}");
            for late in &late {
                let shown = line(&listed, Ready, late, filter, "repo");
                assert_eq!(shown, None, "{filter:?}");
            }
        }
        for late in &late {
            let line = |files, filter, query| line(&listed, files, late, filter, query);
            let reading = Some(StateLine::ReadingFolders);
            assert_eq!(line(Reading, Filter::All, "repo"), reading);
            let no_match = |filter| Some(StateLine::NoMatch(filter));
            for files in [Off, NoFolders] {
                let shown = line(files, Filter::All, "repo");
                assert_eq!(shown, no_match(Filter::All), "no answer will come");
            }
            assert_eq!(line(Ready, Filter::All, "r"), no_match(Filter::All));
            for filter in [Filter::Apps, Filter::Actions] {
                assert_eq!(line(Ready, filter, "repo"), no_match(filter));
            }
            for (files, query, other) in [
                (Off, "repo", StateLine::FilesOff),
                (Reading, "repo", StateLine::ReadingFolders),
                (Ready, "", StateLine::TypeForFiles),
            ] {
                assert_eq!(line(files, Filter::Files, query), Some(other));
            }
        }
        for (filter, query, expected) in [
            (Filter::All, "repo", None),
            (Filter::Files, "repo", None),
            (Filter::All, "r", Some(StateLine::NoMatch(Filter::All))),
            (Filter::Apps, "repo", Some(StateLine::NoMatch(Filter::Apps))),
        ] {
            let asked = Asked::plain(filter, query);
            let no_match = Some(StateLine::NoMatch(filter));
            let shown = super::settled_line(no_match, Ready, &empty, &asked, true);
            assert_eq!(shown, expected, "looked at again: {filter:?}, {query}");
        }
        let failed = line(&Snapshot::default(), Ready, &late[0], Filter::All, "repo");
        assert_eq!(failed, Some(StateLine::Failed), "the apps are missing");
    }

    #[test]
    fn of_a_list_that_changed_by_itself_the_tiles_not_seen_at_their_places_are_held() {
        let old = group(Group::Matches, &["a", "b", "c"]);
        let new = |keys: &[&str]| group(Group::Matches, keys);
        for (selected, keys, held, why) in [
            (0, &["a", "b", "c"][..], &[][..], "as it was"),
            (0, &["a", "x", "b", "c"], &["x", "b", "c"], "after a"),
            (2, &["x", "a", "b", "c"], &["x", "a", "b", "c"], "first"),
            (0, &["a", "b", "c", "x"], &["x"], "behind them all"),
            (0, &["a", "b", "x"], &["x"], "in the place of another"),
            (1, &["a", "b"], &[], "the last one went"),
            (2, &["a", "b"], &["b"], "the selected one went"),
            (1, &["a", "x", "c"], &["x"], "the selected one was replaced"),
            (0, &["a", "c"], &["c"], "one before another went"),
            (0, &["a", "c", "b"], &["c", "b"], "two changed places"),
            (0, &[], &[], "nothing to run"),
        ] {
            for columns in 1..5 {
                let new = new(keys);
                let found = keys_to_hold(&old, selected, &new, columns);
                assert_eq!(found, held, "{why}, {columns}");
            }
        }
        assert_eq!(keys_to_hold(&[], 0, &old, 3), ["a", "b", "c"]);
        assert!(keys_to_hold(&[], 0, &[], 3).is_empty());

        let mut retitled = old.clone();
        retitled[1].title = "Other".into();
        let held = keys_to_hold(&old, 0, &retitled, 3);
        assert!(held.is_empty(), "the same tiles");
    }

    #[test]
    fn a_tile_moves_when_another_row_comes_over_it_though_its_index_stays() {
        let mut old = group(Group::Matches, &["a", "b"]);
        old.extend(group(Group::WeakMatches, &["w"]));
        let mut new = group(Group::Matches, &["a"]);
        new.push(file_tile(&file("x", "x")));
        new.extend(group(Group::WeakMatches, &["w"]));
        assert!(new[2].is(&old[2]));
        for columns in 1..4 {
            let held = keys_to_hold(&old, 0, &new, columns);
            assert_eq!(held, [&new[1].key, "w"], "{columns}");
        }
        let old = group(Group::All, &["a", "b"]);
        let mut new = group(Group::MostUsed, &["m"]);
        new.extend(group(Group::All, &["b"]));
        assert!(new[1].is(&old[1]));
        for columns in 1..4 {
            let held = keys_to_hold(&old, 0, &new, columns);
            assert_eq!(held, ["m", "b"], "under one heading more, {columns}");
        }

        let mut under = group(Group::Matches, &["a", "b"]);
        let first = under.clone();
        under.push(file_tile(&file("x", "x")));
        let held = keys_to_hold(&first, 0, &under, 3);
        assert_eq!(held, [&under[2].key], "files under them all");
    }

    #[test]
    fn a_pending_opening_holds_its_tile_until_it_is_released() {
        let start = Instant::now();
        let late = start + 100 * OPEN_GUARD;
        let mut guard = Guard::default();
        guard.release_pending("a");
        guard.hold_pending("a");
        guard.hold_pending("a");
        guard.hold_pending("b");
        for now in [start, start + OPEN_GUARD, late] {
            assert!(guard.holds("a", now) && guard.holds("b", now));
            assert!(!guard.holds("c", now), "the others are free");
        }
        guard.hold_replaced(["a"], start);
        guard.release_replaced();
        guard.hold("c", late);
        assert!(guard.holds("a", late), "neither a new list nor another run");
        guard.release_pending("a");
        assert!(!guard.holds("a", late) && guard.holds("b", late));

        guard.hold("b", late);
        guard.release_pending("b");
        assert!(guard.holds("b", late), "still held by its time");
        assert!(!guard.holds("b", late + OPEN_GUARD));
    }

    #[test]
    fn a_file_has_a_row_of_its_own_between_the_rows_of_tiles() {
        let grid = [
            Row::Tiles(0..2),
            Row::Tiles(2..3),
            Row::Heading(Group::Files),
            Row::File(3),
            Row::File(4),
            Row::Tiles(5..7),
            Row::Tiles(7..9),
        ];
        let rows_of = |columns| rows(&mixed(), columns, None);
        assert_eq!(rows_of(2), grid);
        assert_eq!(rows_of(1).len(), 9 + 1);
        for (tile, row, column) in [
            (1, Some(0), Some(1)),
            (3, Some(3), None),
            (4, Some(4), None),
            (8, Some(6), Some(1)),
            (9, None, None),
        ] {
            assert_eq!(row_of(&grid, tile), row, "{tile}");
            assert_eq!(column_of(&grid, tile), column, "{tile}");
        }
        let mut no_files = mixed();
        no_files.retain(|tile| tile.group != Group::Files);
        let expected = [Row::Tiles(0..4), Row::Tiles(4..7)];
        assert_eq!(rows(&no_files, 4, None), expected, "one list without files");
    }

    #[test]
    fn heights_count_the_files() {
        let gaps = 5.0 * TILE_GAP;
        for (columns, layout, tiles) in [
            (2, Layout::Grid, 4.0 * TILE_HEIGHT),
            (4, Layout::List, 2.0 * LINE_HEIGHT - 2.0 * TILE_GAP),
        ] {
            let height = rows_height(&rows(&mixed(), columns, None), layout);
            let expected = HEADING_HEIGHT + 2.0 * FILE_HEIGHT + tiles + gaps;
            assert_eq!(height, expected, "{layout:?}");
        }
        let files = [Row::File(0), Row::File(1)];
        for layout in [Layout::Grid, Layout::List] {
            let height = 2.0 * FILE_HEIGHT + TILE_GAP;
            assert_eq!(rows_height(&files, layout), height, "no gap at the end");
            let more = section_height(&files, layout, 1, false, false, PhraseSize::default())
                - section_height(&[], layout, 1, false, false, PhraseSize::default());
            assert_eq!(more, height);
        }
    }

    #[test]
    fn in_a_grid_the_arrows_cross_the_files_and_keep_the_column() {
        // 0 1 / 2 / file 3 / file 4 / 5 6 / 7 8
        let rows = rows(&mixed(), 2, None);
        for (from, column, up, down) in [
            (1, 1, 1, 2),
            (2, 0, 0, 3),
            (3, 0, 2, 4),
            (3, 1, 2, 4),
            (4, 0, 3, 5),
            (4, 1, 3, 6),
            (4, 9, 3, 6),
            (5, 1, 4, 7),
            (6, 0, 4, 8),
        ] {
            let to = |step| moved(&rows, from, column, step);
            assert_eq!((to(Step::Up), to(Step::Down)), (up, down), "{from}");
        }
        for (from, left, right) in [(2, 1, 2), (3, 3, 3), (4, 4, 4), (5, 5, 6), (6, 5, 7)] {
            let to = |step| moved(&rows, from, 0, step);
            assert_eq!((to(Step::Left), to(Step::Right)), (left, right), "{from}");
        }
        let files = [Row::Heading(Group::Files), Row::File(0), Row::File(1)];
        for (from, up, down) in [(0, 0, 1), (1, 0, 1)] {
            let to = |step| moved(&files, from, 0, step);
            assert_eq!((to(Step::Up), to(Step::Down)), (up, down), "{from}");
        }
    }

    #[test]
    fn in_a_list_the_arrows_go_through_the_files_one_by_one() {
        let rows = rows(&mixed(), 1, None);
        for from in 0..9 {
            let to = |step| moved(&rows, from, 0, step);
            assert_eq!(to(Step::Up), from.saturating_sub(1), "up from {from}");
            assert_eq!(to(Step::Down), (from + 1).min(8), "down from {from}");
        }
    }

    #[test]
    fn a_selected_file_stays_selected_by_its_path() {
        let old = shown(&[], &answer("report", &REPORTS), Filter::Files, "report");
        let mut names = vec!["my report"];
        names.extend(REPORTS);
        let mut found = answer("report", &names);
        let rows = &mut Arc::make_mut(&mut found.results).rows;
        rows[3].size = Some(99);
        // Another file of the same name.
        rows[0].name = "report 2".into();
        let new = shown(&[], &found, Filter::Files, "report");
        assert_eq!(kept_selection(&old, 2, &new), 3);
        assert!(!selection_replaced(&old, 2, &new));
        assert!(selection_replaced(&old, 0, &new), "one came before it");
        assert!(selection_replaced(&old, 2, &new[..2]), "it is gone");
    }

    #[cfg(unix)]
    #[test]
    fn two_paths_that_look_alike_are_two_files() {
        use std::os::unix::ffi::OsStringExt;
        let tile = |byte| {
            let mut row = file("a", "a");
            row.path = std::ffi::OsString::from_vec(vec![b'/', byte]).into();
            file_tile(&row)
        };
        assert!(tile(0xff).is(&tile(0xff)) && !tile(0xff).is(&tile(0xfe)));
    }

    #[test]
    fn made_again_the_list_has_the_files_of_the_new_tiles_in_their_place() {
        let mut items = vec![item("a", "A report", &[]), item("w", "Repotr", &[])];
        let made = |items: &[Item], names| {
            let tiles = shown(items, &answer("report", names), Filter::All, "report");
            (tiles, scanned(items))
        };
        let actions = [action("report", "Report a bug", None)];
        let (without, _) = made(&items, &[]);
        let (with, snapshot) = made(&items, &["report 1", "report 2"]);
        let files_came = in_place(&without, with.clone(), &snapshot, &actions);
        assert_eq!(files_came, with);
        assert_eq!(
            in_place(&with, without.clone(), &snapshot, &actions),
            without
        );

        // A scan that finds another app moves no file.
        items.push(item("b", "B report", &[]));
        let (fresh, snapshot) = made(&items, &["report 2", "report 1"]);
        let kept = in_place(&with, fresh, &snapshot, &actions);
        let mut expected = titles(&with);
        expected.insert(2, "B report");
        assert_eq!(titles(&kept), expected);

        // An app whose new title matches less well is still the same tile.
        items[0].title = "A repotr".into();
        let (fresh, snapshot) = made(&items, &["report 1", "report 2"]);
        let kept = in_place(&with, fresh, &snapshot, &actions);
        expected[1] = "B report";
        expected[2] = "A repotr";
        assert_eq!(titles(&kept), expected);
    }

    #[test]
    fn a_new_weak_match_goes_behind_the_one_before_it_when_no_file_shows() {
        let snapshot = scanned(&["a", "b", "c"].map(|key| item(key, "Siri", &[])));
        let old = group(Group::Matches, &["a", "b"]);
        let mut fresh = group(Group::Matches, &["a"]);
        fresh.extend(group(Group::WeakMatches, &["c"]));
        let joined = in_place(&old, fresh, &snapshot, &[]);
        assert_eq!(keys(&joined), ["a", "c", "b"]);
        let first = group(Group::WeakMatches, &["c"]);
        let joined = in_place(&old, first, &snapshot, &[]);
        assert_eq!(keys(&joined), ["c", "a", "b"]);
    }

    #[test]
    fn each_state_of_the_file_search_has_its_line_while_only_files_are_listed() {
        use FileState::*;
        let no_match = StateLine::NoMatch(Filter::Files);
        // The apps do not matter here.
        for snapshot in [&scanned(&[]), &Snapshot::default()] {
            for (files, blank, typed) in [
                (Off, StateLine::FilesOff, StateLine::FilesOff),
                (Reading, StateLine::TypeForFiles, StateLine::ReadingFolders),
                (Ready, StateLine::TypeForFiles, no_match),
            ] {
                let line = |query, tiles| state_line(snapshot, files, Filter::Files, query, tiles);
                for query in ["", "  ", "++"] {
                    assert_eq!(line(query, 0), Some(blank), "{files:?} {query:?}");
                }
                assert_eq!(line("a", 0), Some(typed), "{files:?}");
                let under = (files == Reading).then_some(StateLine::ReadingFolders);
                assert_eq!(line("a", 1), under, "{files:?}");
                assert_eq!(line("", 1), None, "{files:?}");
            }
        }
    }

    #[test]
    fn the_card_stands_for_the_line_of_files_and_last_under_all_for_a_text_that_asks_for_files() {
        use FileState::*;
        let listed = scanned(&[]);
        let app = group(Group::Matches, &["a"]);
        let file = [file_tile(&file("a", "a"))];
        for files in [NotSetUp, Off, NoFolders, Reading, Ready] {
            for filter in Filter::ALL {
                let wants = matches!(files, NotSetUp | NoFolders);
                for query in ["", "r", "repo", "pdf report"] {
                    let at = format!("{files:?} {filter:?} {query:?}");
                    let asked = Asked::plain(filter, query);
                    let is_of_files = wants && filter == Filter::Files;
                    let is_under_all = wants && filter == Filter::All && query.len() > 1;
                    let shown = |tiles: &[Tile], offered| shows_card(files, &asked, tiles, offered);

                    assert_eq!(shown(&[], 1), is_of_files || is_under_all, "{at}");
                    assert_eq!(shown(&[], 0), is_of_files, "{at}: nothing to offer");
                    assert_eq!(shown(&app, 1), is_under_all, "{at}");
                    assert!(!shown(&app, 0) && !shown(&file, 1), "{at}");
                    let line = state_line(&listed, files, filter, query, 0);
                    assert_eq!(line.is_none(), is_of_files, "{at}");
                }
            }
        }
    }

    #[test]
    fn no_state_of_the_file_search_changes_the_line_of_another_filter() {
        use FileState::*;
        let listed = scanned(&[item("zed", "Zed", &[])]);
        for filter in [Filter::All, Filter::Apps, Filter::Actions] {
            for files in [NotSetUp, Off, NoFolders, Reading, Ready] {
                let line = |query, tiles| state_line(&listed, files, filter, query, tiles);
                assert_eq!(line("", 1), None, "{filter:?} {files:?}");
                if (filter, files) == (Filter::All, Reading) {
                    continue;
                }
                assert_eq!(line("zed", 1), None, "{filter:?} {files:?}");
                assert_eq!(line("qq", 0), Some(StateLine::NoMatch(filter)));
            }
        }
    }

    #[test]
    fn under_all_the_first_reading_has_its_line_until_a_file_is_listed() {
        let listed = scanned(&[]);
        let line = |snapshot, query, tiles: &[Tile]| {
            let asked = Asked::plain(Filter::All, query);
            super::state_line(snapshot, FileState::Reading, &asked, tiles, &[])
        };
        let apps = group(Group::Matches, &["a", "b"]);
        let mut with_file = shown(&[], &answer("repo", &["repo"]), Filter::Files, "repo");
        with_file.splice(0..0, apps.clone());
        let reading = Some(StateLine::ReadingFolders);
        assert_eq!(line(&listed, "repo", &[]), reading);
        assert_eq!(line(&listed, "repo", &apps), reading);
        assert_eq!(line(&listed, "repo", &with_file), None);
        for asks_no_file in ["", "  ", "r", "++"] {
            assert_eq!(line(&listed, asks_no_file, &apps), None);
            let no_match = Some(StateLine::NoMatch(Filter::All));
            assert_eq!(line(&listed, asks_no_file, &[]), no_match);
        }
        let failed = Some(StateLine::Failed);
        assert_eq!(line(&Snapshot::default(), "repo", &apps), failed);

        let rows = super::rows(&apps, 1, &[], 0, reading);
        let without = super::rows(&apps, 1, &[], 0, None);
        assert_eq!(rows[..without.len()], without);
        assert_eq!(
            rows[without.len()..],
            [Row::State(StateLine::ReadingFolders)]
        );
    }

    #[test]
    fn the_state_of_the_file_search_comes_from_the_settings_and_the_folders() {
        use FolderState::{NotConnected, Reading, Ready, Stopped, Waiting};
        let paths = |count| Some((0..count).map(|n| format!("/{n}").into()).collect());
        // The states of the folders, each with whether it was read before.
        let state = |files, chosen: Option<usize>, folders: &[(FolderState, bool)]| {
            let settings = LauncherSettings {
                files,
                folders: chosen.and_then(paths),
                ..LauncherSettings::default()
            };
            let known = folders.iter().enumerate();
            let known = known.map(|(n, (state, _))| FolderStatus {
                chosen: format!("/{n}").into(),
                state: state.clone(),
                entries: 0,
                cut: false,
                added: 0,
                is_in_index: false,
                is_still_refused: false,
                refused: Vec::new(),
            });
            let known: Vec<FolderStatus> = known.collect();
            file_state(&settings, &known, |path| {
                let read = known.iter().zip(folders);
                read.into_iter()
                    .any(|(status, (_, read))| status.chosen == path && *read)
            })
        };
        let (first, again) = ((Reading, false), (Reading, true));
        for (files, chosen, folders, expected) in [
            (false, None, vec![], FileState::NotSetUp),
            (false, Some(0), vec![], FileState::Off),
            (false, Some(1), vec![(Ready, true)], FileState::Off),
            (true, None, vec![], FileState::NotSetUp),
            (true, Some(0), vec![], FileState::NoFolders),
            (true, Some(1), vec![], FileState::Reading),
            (true, Some(1), vec![(Waiting, false)], FileState::Reading),
            (true, Some(1), vec![first.clone()], FileState::Reading),
            (true, Some(1), vec![again], FileState::Ready),
            (true, Some(1), vec![(Ready, true)], FileState::Ready),
            (
                true,
                Some(2),
                vec![first.clone(), (Ready, true)],
                FileState::Ready,
            ),
            (
                true,
                Some(2),
                vec![(NotConnected, false), first],
                FileState::Reading,
            ),
            (true, Some(1), vec![(NotConnected, false)], FileState::Ready),
            (true, Some(1), vec![(Stopped, false)], FileState::Ready),
        ] {
            let text = format!("{files} {chosen:?} {folders:?}");
            assert_eq!(state(files, chosen, &folders), expected, "{text}");
        }
    }

    #[test]
    fn new_files_take_the_place_of_the_old_ones_and_move_no_app() {
        let old = mixed();
        let mut fresh = group(Group::Matches, &["c", "a", "b"]);
        fresh.push(file_tile(&file("z", "z")));
        fresh.extend(group(Group::WeakMatches, &["g", "d"]));
        let apps = ["a", "b", "c", "d", "e", "f", "g"];
        let joined = with_files_of(&old, fresh);
        let place = joined.iter().position(|tile| tile.title == "z");
        assert_eq!(place, Some(3));
        let left = joined.iter().filter(|tile| tile.group != Group::Files);
        assert!(left.map(|tile| tile.key.as_str()).eq(apps));
        let files = |tiles: &[Tile]| tiles.iter().filter(|t| t.group == Group::Files).count();
        assert_eq!((files(&joined), joined.len()), (1, 8));
        let good = with_files_of(&old[..3], vec![file_tile(&file("z", "z"))]);
        assert_eq!(good[3].title, "z", "without a weak match they are the last");
        assert_eq!(files(&with_files_of(&old, Vec::new())), 0);
    }

    #[test]
    fn a_files_kind_gives_its_icon() {
        let icon = |kind, is_folder, is_package| {
            file_icon(&FileRow {
                kind,
                is_folder,
                is_package,
                ..file("a", "a")
            })
        };
        for (kind, expected) in [
            (FileKind::Folder, Lucide::Folder),
            (FileKind::Document, Lucide::FileText),
            (FileKind::Pdf, Lucide::FileType),
            (FileKind::Spreadsheet, Lucide::FileSpreadsheet),
            (FileKind::Presentation, Lucide::Presentation),
            (FileKind::Image, Lucide::FileImage),
            (FileKind::Audio, Lucide::FileMusic),
            (FileKind::Video, Lucide::FilePlay),
            (FileKind::Archive, Lucide::FileArchive),
            (FileKind::Code, Lucide::FileCode),
            (FileKind::Other, Lucide::File),
        ] {
            assert_eq!(icon(kind, false, false).path(), expected.path(), "{kind:?}");
            assert_eq!(icon(kind, true, false).path(), Lucide::Folder.path());
        }
        let package = |kind| icon(kind, false, true).path();
        assert_eq!(package(FileKind::Other), Lucide::Package.path());
        let known = package(FileKind::Document);
        assert_eq!(known, Lucide::FileText.path(), "a known kind says more");
    }

    /// The time the rows are drawn at.
    const NOW: u64 = 1_000_000;

    /// `answer` with these files to go on with, each with the seconds since its moment.
    fn with_recent(answer: FileAnswer, files: &[(&str, Reason, i64)]) -> FileAnswer {
        let file = |(name, reason, ago): &(&str, Reason, i64)| RecentFile {
            row: Arc::new(FileRow {
                score: Score::NONE,
                ..file(name, name)
            }),
            reason: *reason,
            moment: NOW as i64 - ago,
        };
        FileAnswer {
            recent: Arc::new(RecentFiles {
                generation: 3,
                files: files.iter().map(file).collect(),
            }),
            ..answer
        }
    }

    const RECENT: [(&str, Reason, i64); 3] = [
        ("report 2", Reason::Opened, 5 * 60),
        ("notes", Reason::Changed, 2 * 3600),
        ("a photo", Reason::Added, 3 * 86_400),
    ];

    #[test]
    fn the_files_to_go_on_with_show_under_files_with_a_blank_text_alone() {
        let answer = with_recent(answer("report", &["report 1", "report 2"]), &RECENT);
        for blank in ["", "   "] {
            let tiles = shown(&[], &answer, Filter::Files, blank);
            assert_eq!(titles(&tiles), ["report 2", "notes", "a photo"]);
            for (tile, recent) in tiles.iter().zip(&answer.recent.files) {
                assert_eq!(tile.group, Group::Files);
                assert_eq!(tile.heading, Some(FileHeading::Recent));
                assert_eq!(tile.kind, TileKind::File(recent.row.clone()));
                assert_eq!(tile.key, file_key(&recent.row.path).unwrap());
                assert_eq!(tile.mass(), None);
            }
            let rows = rows(&tiles, 3, None);
            let heading = Row::FileHeading(FileHeading::Recent);
            assert_eq!(rows, [heading, Row::File(0), Row::File(1), Row::File(2)]);
        }
        assert_eq!(answer.count("", FileHeading::Recent), None);

        let is_recent = |tile: &Tile| tile.heading == Some(FileHeading::Recent);
        let items = [item("zed", "Zed", &[])];
        let without = FileAnswer {
            recent: Arc::default(),
            ..answer.clone()
        };
        for filter in Filter::ALL {
            for text in ["", "  ", "r", "report", "notes", "++"] {
                if filter == Filter::Files && text.trim().is_empty() {
                    continue;
                }
                let tiles = shown(&items, &answer, filter, text);
                assert!(!tiles.iter().any(is_recent), "{filter:?} {text:?}");
                assert_eq!(tiles, shown(&items, &without, filter, text));
            }
        }
        assert!(shown(&items, &without, Filter::Files, "").is_empty());
    }

    #[test]
    fn no_line_shows_beside_the_files_to_go_on_with() {
        let listed = scanned(&[]);
        let line = |answer: &FileAnswer, files| {
            let tiles = shown(&[], answer, Filter::Files, "");
            super::state_line(
                &listed,
                files,
                &Asked::plain(Filter::Files, ""),
                &tiles,
                &[],
            )
        };
        let answer = with_recent(FileAnswer::default(), &RECENT);
        for files in [FileState::Ready, FileState::Reading] {
            assert_eq!(line(&answer, files), None);
            let none = line(&FileAnswer::default(), files);
            assert_eq!(none, Some(StateLine::TypeForFiles));
        }
    }

    #[test]
    fn new_files_to_go_on_with_take_the_place_of_the_old_ones() {
        let listed = |files| {
            let answer = with_recent(FileAnswer::default(), files);
            shown(&[], &answer, Filter::Files, "")
        };
        let (old, fresh) = (listed(&RECENT[..2]), listed(&RECENT[1..]));
        assert_eq!(titles(&old), ["report 2", "notes"]);
        assert_eq!(with_files_of(&old, fresh.clone()), fresh);
        assert_eq!(with_files_of(&[], fresh.clone()), fresh);
        assert!(with_files_of(&old, Vec::new()).is_empty());
        let placed = in_place(&old, fresh.clone(), &scanned(&[]), &[]);
        assert_eq!(placed, fresh, "the one that is gone leaves");
    }

    /// The text of the row of `file`, the only one to go on with, in `locale`.
    fn recent_text(file: (&str, Reason, i64), locale: &str) -> FileText {
        let answer = with_recent(FileAnswer::default(), &[file]);
        let tiles = shown(&[], &answer, Filter::Files, "");
        let TileKind::File(row) = &tiles[0].kind else {
            panic!("no file: {tiles:?}")
        };
        FileText::of(&tiles[0], row, answer.reason_of(&tiles[0], NOW), locale)
    }

    #[test]
    fn a_file_to_go_on_with_says_why_and_when() {
        for (reason, ago, expected) in [
            (Reason::Opened, 0, "Opened just now"),
            (Reason::Opened, 5 * 60, "Opened 5 min ago"),
            (Reason::Changed, 2 * 3600, "Changed 2 h ago"),
            (Reason::Added, 3 * 86_400, "Added 3 d ago"),
            (Reason::Added, -3600, "Added just now"),
        ] {
            let text = recent_text(("notes", reason, ago), "en");
            assert_eq!(text.name, "notes");
            assert_eq!(text.note.as_deref(), Some(expected));
            assert_eq!(text.label(), format!("notes, {expected}"));
        }

        let answer = with_recent(answer("report", &["report 2"]), &RECENT);
        for filter in [Filter::Files, Filter::All] {
            let (tile, text, _) = only_row(&answer, filter, "en");
            assert_eq!(tile.title, "report 2");
            assert_eq!(text.note, None, "{filter:?}: listed for the text");
        }
        let mass = with_recent(
            mass_answer("/work/clone", 240),
            &[("report 7.png", Reason::Opened, 0)],
        );
        let (_, text, _) = only_row(&mass, Filter::Files, "en");
        assert_eq!(text.note.as_deref(), Some("240 files"));
    }

    #[test]
    fn why_a_file_is_one_to_go_on_with_reads_in_every_language() {
        // The text without its time.
        let word = |locale: &str, reason, seconds: i64| {
            let note = recent_text(("notes", reason, seconds), locale).note;
            let text = note.expect("a reason");
            assert!(!text.contains(['%', '_']), "{locale}: {text:?}");
            let ago = i18n::ago_in(locale, seconds as u64);
            let parts = text.split_once(&ago);
            let (before, after) = parts.unwrap_or_else(|| panic!("{locale}: {text:?}"));
            format!("{before}{after}").trim().to_string()
        };
        for language in &i18n::LANGUAGES {
            for seconds in [0, 5 * 60, 2 * 3600, 3 * 86_400] {
                let words = |locale| {
                    [Reason::Opened, Reason::Changed, Reason::Added]
                        .map(|reason| word(locale, reason, seconds))
                };
                let own = words(language.code);
                for (own, english) in own.iter().zip(words("en")) {
                    assert!(own.chars().count() > 1, "{}: {own:?}", language.code);
                    assert_eq!(*own == english, language.code == "en", "{own:?}");
                }
                let [opened, changed, added] = &own;
                assert!(opened != changed && changed != added && opened != added);
            }
        }
    }

    /// The answer to "report" with one row, a mass of `count` files in `folder` whose best one is
    /// "report 7.png".
    fn mass_answer(folder: &str, count: usize) -> FileAnswer {
        let mut answer = answer("report", &["report 7.png"]);
        let row = &mut Arc::make_mut(&mut answer.results).rows[0];
        row.folder = folder.into();
        row.kind = FileKind::Image;
        let key = MassKey {
            folder: folder.into(),
            minute: 0,
        };
        row.mass = Some(Mass { key, count });
        answer
    }

    /// The only tile of `answer` under `filter`, with the texts and the icon of its row.
    fn only_row(answer: &FileAnswer, filter: Filter, locale: &str) -> (Tile, FileText, Lucide) {
        let tiles = shown(&[], answer, filter, "report");
        let tile = tiles.into_iter().find(Tile::is_file);
        let tile = tile.expect("a file");
        let TileKind::File(file) = &tile.kind else {
            panic!("no file: {tile:?}")
        };
        let (text, icon) = (
            FileText::of(&tile, file, answer.reason_of(&tile, NOW), locale),
            row_icon(&tile, file),
        );
        (tile, text, icon)
    }

    #[test]
    fn a_drag_gets_one_file_that_is_on_the_disk_and_not_held() {
        let plain = file("report", "report");
        let folder = FileRow {
            is_folder: true,
            ..plain.clone()
        };
        let package = FileRow {
            is_package: true,
            ..plain.clone()
        };
        for (row, is_directory) in [(&plain, false), (&folder, true), (&package, true)] {
            let tile = file_tile(row);
            let offer = Some((PathBuf::from("/d/report"), is_directory));
            assert_eq!(drag_offer(&tile, false), offer);
            assert_eq!(drag_offer(&tile, true), None, "held");
        }
        let in_cloud = FileRow {
            is_cloud_only: true,
            ..plain
        };
        assert_eq!(drag_offer(&file_tile(&in_cloud), false), None);
        assert_eq!(drag_offer(&group(Group::All, &["a"])[0], false), None);
    }

    #[test]
    fn a_drag_gets_no_mass_but_its_file_where_that_is_drawn_as_itself() {
        let answer = mass_answer("/work/clone", 240);
        let spread = outdated(spreading(&answer, &chosen(0)));
        let offer = Some((PathBuf::from("/d/report 7.png"), false));
        for filter in [Filter::Files, Filter::All] {
            let (mass, ..) = only_row(&answer, filter, "en");
            assert_eq!(drag_offer(&mass, false), None);
            let (alone, ..) = only_row(&spread, filter, "en");
            assert_eq!(drag_offer(&alone, false), offer);
        }
    }

    #[test]
    fn the_pane_tells_the_date_a_file_stands_under_and_its_size() {
        const DAY: i64 = 86_400;
        const KYIV: i32 = 2 * 3600;
        let note = |change: &dyn Fn(&mut FileRow), offset: i32| {
            let mut row = file("report", "report");
            (row.modified, row.created) = (Some(DAY), Some(20_000 * DAY));
            (row.time, row.size) = (row.created, Some(3 << 29));
            change(&mut row);
            let text = FileText::in_pane(&file_tile(&row), &row, |_| offset, "en");
            assert_eq!(text.name, "report");
            text.note
        };
        let says = |text: &str| Some(text.to_string());
        assert_eq!(note(&|_| {}, 0), says("2024-10-04 · 1.5 GB"));
        assert_eq!(note(&|_| {}, -1), says("2024-10-03 · 1.5 GB"));
        let late = |row: &mut FileRow| row.time = Some(20_001 * DAY - 3600);
        assert_eq!(note(&late, 0), says("2024-10-04 · 1.5 GB"));
        assert_eq!(note(&late, KYIV), says("2024-10-05 · 1.5 GB"));
        assert_eq!(note(&|row| row.size = None, 0), says("2024-10-04"));
        assert_eq!(note(&|row| row.time = None, 0), says("1.5 GB"));
        assert_eq!(note(&|row| row.time = Some(-1), KYIV), says("1.5 GB"));
        assert_eq!(note(&|row| row.time = Some(0), -3600), says("1.5 GB"));
        let unknown = |row: &mut FileRow| (row.time, row.size) = (None, None);
        assert_eq!(note(&unknown, 0), None);
        assert_eq!(
            note(&|row| row.is_cloud_only = true, 0),
            says("Still in the cloud")
        );
    }

    #[test]
    fn the_pane_tells_of_a_mass_what_its_row_does() {
        let answer = mass_answer("/work/clone", 214);
        let (tile, row_text, _) = only_row(&answer, Filter::Files, "en");
        let TileKind::File(file) = &tile.kind else {
            panic!("no file: {tile:?}")
        };
        let text = FileText::in_pane(&tile, file, |_| 0, "en");
        assert_eq!(text, row_text);
        assert_eq!(text.name, "clone");
        let spread = outdated(spreading(&answer, &chosen(0)));
        let (tile, ..) = only_row(&spread, Filter::Files, "en");
        let text = FileText::in_pane(&tile, file, |_| 0, "en");
        assert_eq!(text.name, "report 7.png", "a plain file under its mass");
        assert_eq!(text.note.as_deref(), Some("1970-01-01 · 2 B"));
    }

    #[test]
    fn a_mass_of_files_is_its_folder_with_their_number_wherever_files_are_listed() {
        let answer = mass_answer("/work/clone", 240);
        for filter in [Filter::Files, Filter::All] {
            let (tile, text, icon) = only_row(&answer, filter, "en");
            assert_eq!(tile.mass().map(|mass| mass.count), Some(240));
            assert_eq!(text.name, "clone");
            assert_eq!(text.note.as_deref(), Some("240 files"));
            assert_eq!(text.label(), "clone, 240 files");
            assert_eq!(icon.path(), Lucide::Folder.path());
        }

        let spread = outdated(spreading(&answer, &chosen(0)));
        let (tile, text, icon) = only_row(&spread, Filter::All, "en");
        assert_eq!(tile.mass(), None);
        assert_eq!((text.name.as_str(), &text.note), ("report 7.png", &None));
        assert_eq!(text.label(), "report 7.png");
        assert_eq!(icon.path(), Lucide::FileImage.path());
    }

    #[test]
    fn a_mass_in_a_root_or_in_a_folder_with_an_odd_name_has_a_name() {
        for (folder, name) in [
            ("/", "/"),
            ("/work/clone/", "clone"),
            ("/work/\u{fffd}\u{fffd}", "\u{fffd}\u{fffd}"),
            ("", ""),
        ] {
            let (_, text, _) = only_row(&mass_answer(folder, 21), Filter::Files, "en");
            assert_eq!(text.name, name, "{folder:?}");
            assert_eq!(text.label(), format!("{name}, 21 files"));
        }
    }

    #[test]
    fn the_number_of_a_mass_reads_right_in_every_language() {
        let number = |locale: &str, count| {
            let (_, text, _) = only_row(&mass_answer("/d", count), Filter::Files, locale);
            text.note.expect("a number")
        };
        for language in &i18n::LANGUAGES {
            for count in [1, 2, 5, 21, 240] {
                let text = number(language.code, count);
                let word = text.strip_prefix(&count.to_string());
                let word = word.unwrap_or_else(|| panic!("{}: {text:?}", language.code));
                let is_word = !word.trim().is_empty() && !word.contains(['%', '_', '.']);
                assert!(is_word, "{}: {text:?}", language.code);
            }
            if language.code != "en" {
                let text = number(language.code, 240);
                assert_ne!(text, "240 files", "{}", language.code);
            }
        }
        for (locale, expected) in [
            (
                "en",
                ["1 file", "2 files", "5 files", "21 files", "240 files"],
            ),
            (
                "ru",
                ["1 файл", "2 файла", "5 файлов", "21 файл", "240 файлов"],
            ),
            (
                "uk",
                ["1 файл", "2 файли", "5 файлів", "21 файл", "240 файлів"],
            ),
        ] {
            assert_eq!(
                [1, 2, 5, 21, 240].map(|count| number(locale, count)),
                expected
            );
        }
    }

    /// The answer to "report" on 24 December 2026 with these files, best first; each period counts
    /// 100 files more than its number.
    fn dated(files: &[(&str, Period)]) -> FileAnswer {
        let mut answer = answer(
            "report",
            &files.iter().map(|file| file.0).collect::<Vec<_>>(),
        );
        let now = 86_400 * toolcrab_core::calendar::days_from_civil(2026, 12, 24);
        answer.times = Times::at(now as u64, |_| 0);
        let results = Arc::make_mut(&mut answer.results);
        results.spans = answer.times.spans().clone();
        results.counts = (0..results.spans.count()).map(|span| 100 + span).collect();
        for (row, (_, period)) in results.rows.iter_mut().zip(files) {
            row.span = answer.times.span(*period).expect("a period");
        }
        answer
    }

    const NOVEMBER: Period = Period::Month {
        month: 11,
        year: None,
    };
    const DATED: [(&str, Period); 6] = [
        ("report 1", Period::PastWeek),
        ("report 2", NOVEMBER),
        ("report 3", Period::Today),
        ("report 4", Period::NoDate),
        ("report 5", Period::PastWeek),
        ("report 6", Period::Today),
    ];

    fn under(period: Period) -> Row {
        Row::FileHeading(FileHeading::Time(period))
    }

    const BEST: Row = Row::FileHeading(FileHeading::Best);

    #[test]
    fn files_alone_stand_under_the_best_match_and_then_by_time_the_newest_first() {
        let tiles = shown(&[], &dated(&DATED), Filter::Files, "report");
        let order = [
            "report 1", "report 3", "report 6", "report 5", "report 2", "report 4",
        ];
        assert_eq!(titles(&tiles), order);
        let expected = [
            BEST,
            Row::File(0),
            under(Period::Today),
            Row::File(1),
            Row::File(2),
            under(Period::PastWeek),
            Row::File(3),
            under(NOVEMBER),
            Row::File(4),
            under(Period::NoDate),
            Row::File(5),
        ];
        let rows = rows(&tiles, 3, None);
        assert_eq!(rows, expected);
        let height = 5.0 * HEADING_HEIGHT + 6.0 * FILE_HEIGHT + 5.0 * TILE_GAP;
        for layout in [Layout::Grid, Layout::List] {
            assert_eq!(rows_height(&rows, layout), height);
        }
        for tile in 0..5 {
            assert_eq!(moved(&rows, tile, 0, Step::Down), tile + 1);
            assert_eq!(moved(&rows, tile + 1, 0, Step::Up), tile);
        }

        let one = shown(&[], &dated(&DATED[..1]), Filter::Files, "report");
        assert_eq!(super::rows(&one, 3, &[], 0, None), [BEST, Row::File(0)]);
    }

    /// The answer to "all pdf" with the files of [`DATED`], the newest first.
    fn all_pdf() -> FileAnswer {
        let mut files = DATED;
        let times = dated(&[]).times;
        files.sort_by_key(|(_, period)| times.span(*period));
        let mut answer = dated(&files);
        answer.kind = Some(FileKind::Pdf);
        let results = Arc::make_mut(&mut answer.results);
        (results.text, results.kind) = (String::new(), answer.kind);
        for row in &mut results.rows {
            row.score = Score::NONE;
        }
        answer
    }

    /// The tiles of the files alone for `text`, read as a phrase.
    fn for_phrase(answer: &FileAnswer, text: &str) -> Vec<Tile> {
        let asked = Asked::new(Filter::Files, text, &answer.times);
        let snapshot = scanned(&[]);
        super::tiles(&snapshot, &[], answer, &snapshot.usage, &asked, 100)
    }

    #[test]
    fn files_asked_for_without_a_name_all_stand_under_their_times() {
        let mut answer = all_pdf();
        let recent = RecentFile {
            row: Arc::new(file("recent", "recent")),
            reason: Reason::Changed,
            moment: 1,
        };
        answer.recent = Arc::new(RecentFiles {
            files: vec![recent],
            ..RecentFiles::default()
        });
        let tiles = for_phrase(&answer, "all pdf");
        let newest_first = [
            "report 3", "report 6", "report 1", "report 5", "report 2", "report 4",
        ];
        assert_eq!(titles(&tiles), newest_first);
        let expected = [
            under(Period::Today),
            Row::File(0),
            Row::File(1),
            under(Period::PastWeek),
            Row::File(2),
            Row::File(3),
            under(NOVEMBER),
            Row::File(4),
            under(Period::NoDate),
            Row::File(5),
        ];
        assert_eq!(rows(&tiles, 3, None), expected);
        for blank in ["", "  "] {
            assert_eq!(titles(&for_phrase(&answer, blank)), ["recent"]);
        }

        let week = of_period(wanting(&answer, Some(Period::PastWeek)), Period::PastWeek);
        let expected = [under(Period::PastWeek), Row::File(0), Row::File(1)];
        assert_eq!(rows(&for_phrase(&week, "all pdf"), 3, None), expected);

        // The files of a name that was taken away since, the best first.
        let mut named = dated(&DATED);
        named.kind = Some(FileKind::Pdf);
        Arc::make_mut(&mut named.results).kind = named.kind;
        let kept = for_phrase(&outdated(named), "all pdf");
        assert_eq!(titles(&kept), newest_first);
        assert_eq!(kept[0].heading, Some(FileHeading::Time(Period::Today)));
    }

    #[test]
    fn a_phrase_without_a_name_has_the_lines_of_a_text_that_asks_for_files() {
        let listed = scanned(&[]);
        let mut found = all_pdf();
        Arc::make_mut(&mut found.results).rows.clear();
        let asked = Asked::new(Filter::Files, "all pdf", &found.times);
        let line = |files, answer: &FileAnswer| {
            let line = super::state_line(&listed, files, &asked, &[], &[]);
            super::settled_line(line, files, answer, &asked, false)
        };
        let no_match = Some(StateLine::NoMatch(Filter::Files));
        assert_eq!(line(FileState::Ready, &found), no_match);
        assert_eq!(line(FileState::Ready, &outdated(found.clone())), None);
        let reading = Some(StateLine::ReadingFolders);
        assert_eq!(line(FileState::Reading, &found), reading);
    }

    /// That `answer` gives the same files under All as under Files, in the same rows but for the
    /// name and the strip of times above them, between a good and a weak app.
    #[track_caller]
    fn assert_same_files(answer: &FileAnswer, what: &str) {
        let items = [item("scattered", "Red pepper port", &[])];
        let alone = shown(&items, answer, Filter::Files, "report");
        let all = shown(&items, answer, Filter::All, "report");
        let count = alone.len();
        assert_eq!(all[1..=count], alone, "{what}");
        assert_eq!(all[0].title, "Report a bug");
        assert_eq!(all[count + 1].title, "Red pepper port");
        let mut expected = vec![Row::Tiles(0..1), Row::Heading(Group::Files), Row::Strip];
        let rows = rows_under(&alone, answer, Filter::Files);
        expected.extend(rows.into_iter().map(|row| match row {
            Row::File(tile) => Row::File(tile + 1),
            row => row,
        }));
        expected.push(Row::Tiles(count + 1..count + 2));
        assert_eq!(rows_under(&all, answer, Filter::All), expected, "{what}");
        for from in 0..=count {
            let rows = rows_under(&all, answer, Filter::All);
            assert_eq!(moved(&rows, from, 0, Step::Down), from + 1, "{what}");
            assert_eq!(moved(&rows, from + 1, 0, Step::Up), from, "{what}");
        }
    }

    #[test]
    fn among_all_matches_the_files_stand_as_they_do_alone() {
        let all = with_masses();
        assert_same_files(&all, "all times");
        let week = Period::PastWeek;
        let of_week = of_period(wanting(&all, Some(week)), week);
        assert_same_files(&of_week, "one time");
        assert_same_files(&outdated(wanting(&all, Some(week))), "on the way to it");
        assert_same_files(
            &outdated(spreading(&all, &chosen(5))),
            "on the way to a mass",
        );
        assert_same_files(&spreading(&of_mass(&chosen(5)), &chosen(5)), "a mass");
    }

    #[test]
    fn a_chosen_time_or_mass_without_a_file_has_its_way_back_after_all_tiles() {
        let items = [item("scattered", "Red pepper port", &[])];
        let none = wanting(&dated(&[]), Some(Period::PastWeek));
        let in_mass = spreading(&none, &chosen(5));
        for (answer, back) in [(&none, under(Period::PastWeek)), (&in_mass, MASS)] {
            let all = shown(&items, answer, Filter::All, "report");
            let name = Row::Heading(Group::Files);
            let alone = [name, Row::Strip, back.clone()];
            let expected = [&[Row::Tiles(0..2)], &alone[..]].concat();
            assert_eq!(rows_under(&all, answer, Filter::All), expected);
            let expected = [&[Row::Tiles(0..1)], &alone[..]].concat();
            assert_eq!(rows_under(&all[1..], answer, Filter::All), expected);
            assert_eq!(rows_under(&[], answer, Filter::All), alone);
            assert_eq!(rows_under(&[], answer, Filter::Files), [back]);
        }
        let all = shown(&items, &dated(&[]), Filter::All, "report");
        let rows = rows_under(&all, &dated(&[]), Filter::All);
        assert_eq!(rows, [Row::Tiles(0..2)], "nothing chosen");
    }

    #[test]
    fn the_strip_is_a_row_among_all_matches_only_with_bars_over_files_or_a_choice() {
        let has_strip = |answer: &FileAnswer, filter| {
            let tiles = shown(&[], answer, filter, "report");
            rows_under(&tiles, answer, filter).contains(&Row::Strip)
        };
        let with_files = dated(&DATED);
        assert!(has_strip(&with_files, Filter::All));
        assert!(!has_strip(&with_files, Filter::Files), "above the list");
        assert!(!has_strip(&dated(&[]), Filter::All), "no file");

        let without_bars = |mut answer: FileAnswer| {
            Arc::make_mut(&mut answer.results).counts.fill(0);
            answer
        };
        assert!(!has_strip(&without_bars(with_files), Filter::All));
        let empty = without_bars(wanting(&dated(&[]), Some(NOVEMBER)));
        assert!(has_strip(&empty, Filter::All), "the chosen time has a bar");

        let alone = [Row::Strip, Row::File(0)];
        for layout in [Layout::Grid, Layout::List] {
            assert_eq!(rows_height(&alone, layout), STRIP_HEIGHT + FILE_HEIGHT);
        }
    }

    #[test]
    fn what_was_understood_is_a_row_among_all_matches_with_or_without_a_file() {
        let (full, none) = (dated(&DATED), dated(&[]));
        let chosen = wanting(&none, Some(Period::PastWeek));
        let files = shown(&[], &full, Filter::Files, "report");
        let head = |tiles: &[Tile], answer: &FileAnswer, filter, text: &str, state| {
            files_head(
                tiles,
                answer,
                &Asked::new(filter, text, &answer.times),
                state,
            )
        };
        let name = Row::Heading(Group::Files);
        let ready = FileState::Ready;
        for state in [FileState::Reading, ready] {
            let expected = [name.clone(), Row::Understood, Row::Strip];
            let rows = head(&files, &full, Filter::All, "pdf report", state);
            assert_eq!(rows, expected);
            let rows = head(&[], &none, Filter::All, "pdf report", state);
            assert_eq!(rows, expected[..2], "no file");
            let rows = head(&[], &chosen, Filter::All, "report yesterday", state);
            let back = [under(Period::PastWeek)];
            assert_eq!(rows, [&expected[..], &back].concat(), "no file of a time");
        }
        assert_eq!(head(&[], &none, Filter::All, "report", ready), []);
        assert_eq!(head(&[], &none, Filter::Files, "pdf report", ready), []);
        assert_eq!(head(&[], &none, Filter::Apps, "pdf report", ready), []);
        let off = head(&[], &none, Filter::All, "pdf report", FileState::Off);
        assert_eq!(off, []);

        let row = CHIP_HEIGHT + tokens::GAP;
        for layout in [Layout::Grid, Layout::List] {
            let height = |rows: &[Row]| rows_height(rows, layout);
            assert_eq!(height(&[Row::Understood, Row::Strip]), row + STRIP_HEIGHT);
            assert_eq!(height(&[Row::Understood]), CHIP_HEIGHT, "no gap at the end");
        }
    }

    #[test]
    fn a_head_without_a_file_stands_after_all_tiles_with_its_line_last() {
        let weak = [item("scattered", "Red pepper port", &[])];
        let (none, found) = (dated(&[]), dated(&DATED));
        let asked = Asked::new(Filter::All, "pdf report", &none.times);
        let rows = |answer: &FileAnswer, state| {
            let tiles = shown(&weak, answer, Filter::All, "report");
            let head = files_head(&tiles, answer, &asked, FileState::Ready);
            let bare_at = bare_head_place(&tiles, answer, &asked);
            let rows = super::rows(&tiles, 3, &head, bare_at, state);
            (rows, tiles.len())
        };
        let name = Row::Heading(Group::Files);
        let no_file = StateLine::NoMatch(Filter::Files);
        let (bare, _) = rows(&none, Some(no_file));
        let line = Row::State(no_file);
        let expected = [Row::Tiles(0..2), name.clone(), Row::Understood, line];
        assert_eq!(bare, expected);
        for layout in [Layout::Grid, Layout::List] {
            let above = layout.tile_height() + TILE_GAP + HEADING_HEIGHT;
            let height = above + CHIP_HEIGHT + tokens::GAP + tokens::EMPTY_STATE_HEIGHT;
            assert_eq!(rows_height(&bare, layout), height);
        }
        for step in STEPS {
            assert!(moved(&bare, 0, 0, step) < 2, "only tiles are selected");
        }

        let (with_files, count) = rows(&found, None);
        let above = [Row::Tiles(0..1), name, Row::Understood, Row::Strip];
        assert_eq!(with_files[..4], above);
        assert_eq!(with_files.last(), Some(&Row::Tiles(count - 1..count)));
    }

    #[test]
    fn a_head_keeps_its_place_while_the_files_of_another_choice_are_awaited() {
        let items = [item("scattered", "Red pepper port", &[])];
        let asked = Asked::plain(Filter::All, "report");
        let place = |answer: &FileAnswer| {
            let tiles = shown(&items, answer, Filter::All, "report");
            let apps: Vec<Tile> = tiles.into_iter().filter(|tile| !tile.is_file()).collect();
            assert_eq!(apps.len(), 2);
            bare_head_place(&apps, answer, &asked)
        };
        let all = dated(&DATED);
        assert_eq!(place(&wanting(&all, Some(NOVEMBER))), 1, "of a time");
        assert_eq!(place(&spreading(&all, &chosen(5))), 1, "of a mass");
        let weak = answer("report", &["repotr.txt"]);
        assert_eq!(place(&wanting(&weak, Some(NOVEMBER))), 2, "weak files");

        let none = dated(&[]);
        assert_eq!(place(&none), 2);
        assert_eq!(place(&wanting(&none, Some(NOVEMBER))), 2, "none before");
        let november = of_period(wanting(&none, Some(NOVEMBER)), NOVEMBER);
        assert_eq!(place(&november), 2, "the answer is there");
    }

    #[test]
    fn under_all_a_head_without_a_file_has_the_line_of_files_under_the_tiles() {
        let (listed, none) = (scanned(&[]), dated(&[]));
        let apps = group(Group::Matches, &["a", "b"]);
        let mut with_file = shown(&[], &dated(&DATED), Filter::Files, "report");
        with_file.splice(0..0, apps.clone());
        let line = |answer: &FileAnswer, text, files, tiles: &[Tile]| {
            let asked = Asked::new(Filter::All, text, &answer.times);
            let head = files_head(tiles, answer, &asked, files);
            super::state_line(&listed, files, &asked, tiles, &head)
        };
        let ready = FileState::Ready;
        let no_file = Some(StateLine::NoMatch(Filter::Files));
        let chosen = wanting(&none, Some(Period::PastWeek));
        assert_eq!(line(&none, "pdf report", ready, &apps), no_file);
        assert_eq!(line(&chosen, "report", ready, &apps), no_file);
        assert_eq!(line(&none, "report", ready, &apps), None, "a plain text");
        assert_eq!(line(&none, "pdf report", ready, &with_file), None);
        assert_eq!(line(&none, "pdf report", FileState::Off, &apps), None);
        let of_all = Some(StateLine::NoMatch(Filter::All));
        assert_eq!(line(&none, "pdf report", ready, &[]), of_all);
        let reading = line(&none, "pdf report", FileState::Reading, &apps);
        assert_eq!(reading, Some(StateLine::ReadingFolders));

        let asked = Asked::new(Filter::All, "pdf report", &none.times);
        let settled = |is_looking| super::settled_line(no_file, ready, &none, &asked, is_looking);
        assert_eq!(settled(true), None, "the folders are looked at again");
        let owed = outdated(none.clone());
        let settled = super::settled_line(no_file, ready, &owed, &asked, false);
        assert_eq!(settled, None, "the answer is owed");
    }

    #[test]
    fn only_headings_stand_above_the_first_line() {
        let answer = dated(&DATED);
        let mut files = shown(&[], &answer, Filter::All, "report");
        let with_app = rows_under(&files, &answer, Filter::All);
        assert!(is_first_line(&with_app, 0));
        assert!(!is_first_line(&with_app, row_of(&with_app, 1).unwrap()));
        files.remove(0);
        let rows = rows_under(&files, &answer, Filter::All);
        let place = |tile| row_of(&rows, tile).unwrap();
        assert_eq!(place(0), 3);
        assert!(is_first_line(&rows, place(0)) && !is_first_line(&rows, place(1)));
    }

    #[test]
    fn a_heading_has_the_number_of_the_answer_and_none_until_that_is_there() {
        let answer = dated(&DATED);
        let today = FileHeading::Time(Period::Today);
        for (heading, number) in [
            (FileHeading::Best, None),
            (today, Some(100)),
            (FileHeading::Time(Period::PastWeek), Some(102)),
            (FileHeading::Time(NOVEMBER), Some(104)),
            (FileHeading::Time(Period::NoDate), Some(171)),
        ] {
            assert_eq!(answer.count("report", heading), number, "{heading:?}");
        }
        assert_eq!(answer.count("repor", today), None, "another text");
        assert_eq!(outdated(answer.clone()).count("report", today), None);
        let mut stopped = answer;
        Arc::make_mut(&mut stopped.results).counts.clear();
        assert_eq!(stopped.count("report", today), None);
        assert_eq!(FileAnswer::default().count("", today), None);
    }

    #[test]
    fn a_late_answer_holds_the_files_it_moves_and_not_for_a_number() {
        let list = |answer: &FileAnswer| shown(&[], answer, Filter::Files, "report");
        let old = dated(&DATED);
        let before = list(&outdated(old.clone()));
        assert_eq!(before, list(&old));
        assert!(keys_to_hold(&before, 0, &list(&old), 3).is_empty());

        let mut files = DATED;
        files[5].1 = Period::Yesterday;
        let after = list(&dated(&files));
        assert_eq!(titles(&after)[..3], titles(&before)[..3], "its index stays");
        let held: Vec<&str> = after[2..].iter().map(|tile| tile.key.as_str()).collect();
        assert_eq!(keys_to_hold(&before, 0, &after, 3), held);
        assert_eq!(kept_selection(&before, 2, &after), 2);

        files[5].1 = Period::NoDate;
        let after = list(&dated(&files));
        assert_eq!(kept_selection(&before, 2, &after), 5, "with its file");
    }

    /// `answer` made for the files of `only` alone, as the search leaves out the others.
    fn of_period(mut answer: FileAnswer, only: Period) -> FileAnswer {
        let span = answer.times.span(only).expect("a period");
        let results = Arc::make_mut(&mut answer.results);
        results.only = Some(Only::Span(span));
        results.rows.retain(|row| row.span == span);
        answer
    }

    fn wanting(answer: &FileAnswer, only: Option<Period>) -> FileAnswer {
        FileAnswer {
            only,
            ..answer.clone()
        }
    }

    #[test]
    fn the_files_of_one_period_stand_in_the_order_of_the_answer_under_it_alone() {
        let week = Some(Period::PastWeek);
        let list = |answer: &FileAnswer, query| shown(&[], answer, Filter::Files, query);
        let all = dated(&DATED);
        let of_week = of_period(all.clone(), Period::PastWeek);
        let expected = [under(Period::PastWeek), Row::File(0), Row::File(1)];
        let on_the_way = outdated(wanting(&all, week));
        let back = outdated(wanting(&of_week, None));
        for (answer, what) in [
            (&on_the_way, "from the answer for all"),
            (&wanting(&of_week, week), "its own answer"),
            (&back, "until all are there again"),
        ] {
            let tiles = list(answer, "report");
            assert_eq!(titles(&tiles), ["report 1", "report 5"], "{what}");
            assert_eq!(rows(&tiles, 3, None), expected, "{what}");
            let heading = FileHeading::Time(Period::PastWeek);
            assert_eq!(answer.count("report", heading), Some(102), "{what}");
            assert_eq!(answer.count("repor", heading), None, "{what}");
        }
        for late in [&on_the_way, &back] {
            assert!(!late.is_for("report"));
            assert!(list(late, "repor").is_empty(), "another text");
            let mut other_day = late.clone();
            other_day.times = Times::at(9, |_| 0);
            assert!(list(&other_day, "report").is_empty(), "other spans");
        }
        let among_all = shown(&[], &back, Filter::All, "report");
        assert_eq!(file_titles(&among_all), ["report 1", "report 5"]);
        let heading = Some(FileHeading::Time(Period::PastWeek));
        let mut files = among_all.iter().filter(|tile| tile.is_file());
        assert!(files.all(|tile| tile.heading == heading));
    }

    /// The mass of `minute` in "/work/clone", chosen when its row said 240 files.
    fn chosen(minute: i64) -> ChosenMass {
        ChosenMass {
            key: MassKey {
                folder: "/work/clone".into(),
                minute,
            },
            name: "clone".into(),
            count: 240,
        }
    }

    fn spreading(answer: &FileAnswer, mass: &ChosenMass) -> FileAnswer {
        FileAnswer {
            mass: Some(mass.clone()),
            ..answer.clone()
        }
    }

    /// [`DATED`], where "report 5" and "report 1" stand for the masses of the minutes 5 and 6.
    fn with_masses() -> FileAnswer {
        let mut answer = dated(&DATED);
        let rows = &mut Arc::make_mut(&mut answer.results).rows;
        for (row, minute) in [(4, 5), (0, 6)] {
            let ChosenMass { key, count, .. } = chosen(minute);
            rows[row].mass = Some(Mass { key, count });
        }
        answer
    }

    #[test]
    fn a_mass_that_becomes_a_file_at_its_place_is_held_and_so_the_other_way_round() {
        let list = |answer: &FileAnswer| shown(&[], answer, Filter::Files, "report");
        let (folded, plain) = (list(&with_masses()), list(&dated(&DATED)));
        assert_eq!(titles(&folded), titles(&plain));
        let masses = folded.iter().filter(|tile| tile.mass().is_some());
        let changed: Vec<&str> = masses.map(|tile| tile.key.as_str()).collect();
        assert_eq!(changed.len(), 2);
        assert_eq!(keys_to_hold(&folded, 0, &plain, 3), changed);
        assert_eq!(keys_to_hold(&plain, 0, &folded, 3), changed);

        let mut fewer = with_masses();
        for row in &mut Arc::make_mut(&mut fewer.results).rows {
            if let Some(mass) = &mut row.mass {
                mass.count -= 1;
            }
        }
        assert!(keys_to_hold(&folded, 0, &list(&fewer), 3).is_empty());
    }

    /// The answer made for `mass` alone. One of its rows says that it stands for a mass.
    fn of_mass(mass: &ChosenMass) -> FileAnswer {
        let mut answer = with_masses();
        let results = Arc::make_mut(&mut answer.results);
        results.only = Some(Only::Mass(mass.key.clone()));
        answer
    }

    const MASS: Row = Row::FileHeading(FileHeading::Mass);

    #[test]
    fn a_chosen_mass_is_wanted_before_the_period() {
        let mass = chosen(5);
        let week = Some(Period::PastWeek);
        let all = dated(&DATED);
        let of_week = all.times.span(Period::PastWeek).map(Only::Span);
        assert!(of_week.is_some());
        for (only, without) in [(None, None), (week, of_week)] {
            let answer = wanting(&all, only);
            assert_eq!(answer.wanted(), without);
            let of_mass = Some(Only::Mass(mass.key.clone()));
            assert_eq!(spreading(&answer, &mass).wanted(), of_mass, "{only:?}");
        }
    }

    #[test]
    fn the_files_of_a_chosen_mass_stand_in_the_order_of_the_answer_under_it_alone() {
        let mass = chosen(5);
        for only in [None, Some(Period::PastWeek)] {
            let answer = spreading(&wanting(&of_mass(&mass), only), &mass);
            assert!(answer.is_for("report"));
            for answer in [&answer, &outdated(answer.clone())] {
                let tiles = shown(&[], answer, Filter::Files, "report");
                assert_eq!(titles(&tiles), DATED.map(|file| file.0), "{only:?}");
                let mut expected = vec![MASS];
                expected.extend((0..DATED.len()).map(Row::File));
                assert_eq!(rows(&tiles, 3, None), expected);
                assert!(tiles.iter().all(|tile| tile.mass().is_none()));
                assert_eq!(answer.count("report", FileHeading::Mass), Some(240));
            }
        }
    }

    #[test]
    fn until_the_files_of_a_chosen_mass_are_there_its_row_stands_for_them_as_a_file() {
        let mass = chosen(5);
        let all = with_masses();
        let week = Period::PastWeek;
        let of_week = of_period(wanting(&all, Some(week)), week);
        for (before, what) in [(&all, "all times"), (&of_week, "a period")] {
            assert!(before.is_for("report"));
            let late = outdated(spreading(before, &mass));
            let (tile, text, icon) = only_row(&late, Filter::Files, "en");
            assert_eq!((text.name.as_str(), text.note), ("report 5", None));
            assert_eq!(icon.path(), Lucide::File.path());
            // The other mass is of the same folder.
            assert_eq!(rows(&[tile], 3, None), [MASS, Row::File(0)]);
            let tiles = shown(&[], &late, Filter::Files, "report");
            assert_eq!(titles(&tiles), ["report 5"], "{what}");
            assert_eq!(late.count("report", FileHeading::Mass), Some(240));

            let other = outdated(spreading(before, &chosen(6)));
            let tiles = shown(&[], &other, Filter::Files, "report");
            assert_eq!(titles(&tiles), ["report 1"], "{what}");
            let gone = outdated(spreading(before, &chosen(7)));
            assert!(shown(&[], &gone, Filter::Files, "report").is_empty());
        }
    }

    #[test]
    fn the_files_of_a_mass_stand_in_for_no_others() {
        let mass = chosen(5);
        let made = of_mass(&mass);
        for only in [None, Some(Period::PastWeek)] {
            let back = wanting(&made, only);
            for answer in [&back, &spreading(&back, &chosen(6))] {
                assert!(!answer.is_of_other_choice("report"));
                for answer in [answer, &outdated(answer.clone())] {
                    for filter in [Filter::Files, Filter::All] {
                        for query in ["report", "repor"] {
                            let tiles = shown(&[], answer, filter, query);
                            assert!(file_titles(&tiles).is_empty(), "{only:?} {query:?}");
                        }
                    }
                }
            }
        }
    }
}
