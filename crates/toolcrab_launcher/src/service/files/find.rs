//! Finds the files whose name matches a typed text.

use std::cmp::{Ordering, Reverse};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf, is_separator};
use std::sync::atomic::{self, AtomicUsize};
use std::thread;

use frizbee::{CaseMatching, Config, Matcher, Matching, Pattern, PatternConfig, SortStrategy};

use super::super::fold::{fold, words};
use super::super::score::{Query, Score, match_folder, may_have_typo, score_file, score_folders};
use super::{BLOCK, Block, Entry, FileIndex, NO_DATE, ROOT, RootFiles, Row};

/// The most files [`find`] gives, not counting those opened before.
pub const MAX_HITS: usize = 300;
/// The most matching files of one folder and minute that keep a row each; more are a mass.
pub const MAX_LOOSE: usize = 20;

/// The most threads of one search.
const MAX_THREADS: usize = 4;
/// The blocks that are worth one more thread.
const BLOCKS_PER_THREAD: usize = 8;

/// Spans of time, the newest first, and one more, the last, for the files in none of them. All
/// times are in seconds since 1970. The default has only that last one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Spans {
    end: i64,
    /// Each no later than the one before it.
    starts: Vec<i64>,
}

impl Spans {
    /// Span `i` begins at `starts[i]` and ends before the span before it begins; the first one ends
    /// with `end`, which it includes. Any input is fine: a time that is not after `end` is in the
    /// first span whose start is not after the time. So a span that starts no earlier than one
    /// before it, or after `end`, is empty but keeps its number.
    pub fn new(end: i64, mut starts: Vec<i64>) -> Self {
        let mut earliest = i64::MAX;
        for start in &mut starts {
            earliest = earliest.min(*start);
            *start = earliest;
        }
        Self { end, starts }
    }

    /// How many there are, with the last one.
    pub fn count(&self) -> usize {
        self.starts.len() + 1
    }

    /// The number of the span that holds `time`: the last one for `None`, for a time after the end
    /// and for one before every start.
    fn of(&self, time: Option<i64>) -> usize {
        match time {
            Some(time) if time <= self.end => self.starts.partition_point(|start| *start > time),
            _ => self.starts.len(),
        }
    }
}

/// A stretch of time in seconds since 1970, with both its ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Between {
    pub first: i64,
    pub last: i64,
}

impl Between {
    /// `None`, the time of a file without a date, is in no stretch.
    pub fn holds(&self, time: Option<i64>) -> bool {
        time.is_some_and(|time| (self.first..=self.last).contains(&time))
    }
}

/// Which of the matching files are wanted, when not all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Only {
    /// Those in the span of this number; none when there is no such span.
    Span(usize),
    /// Those of this folder and minute, each a hit of its own, at most [`MAX_HITS`]; without those
    /// opened before, which are no members.
    Mass(MassKey),
}

/// Tells one mass from the others: more than [`MAX_LOOSE`] matching files that lie directly in one
/// folder and have their [`time_of`] in one minute.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MassKey {
    /// The exact path of the folder.
    pub folder: PathBuf,
    /// In minutes since 1970, rounded down.
    pub minute: i64,
}

impl MassKey {
    /// `None` for a file without a time, which is in no mass.
    pub fn of(entry: &Entry) -> Option<Self> {
        Some(Self {
            minute: minute_of(entry.row)?,
            folder: entry.folder(),
        })
    }
}

fn minute_of(row: &Row) -> Option<i64> {
    time_of_row(row).map(|time| time.div_euclid(60))
}

/// A file that matches.
#[derive(Debug, Clone, Copy)]
pub struct Hit<'a> {
    pub entry: Entry<'a>,
    /// Compares with that of an app for the same text.
    pub score: Score,
    /// The number of the span that holds its [`time_of`].
    pub span: usize,
    /// How many files it stands for, itself among them, when it is the best of a mass; the others
    /// are no hits.
    pub mass: Option<usize>,
    /// The place of its part in the index.
    part: usize,
}

/// The files that make a mass when they are many: those of one part of the index, by its place, of
/// one folder there and of one minute.
type Group = (usize, u32, i64);

fn group_of(part: usize, row: &Row) -> Option<Group> {
    Some((part, row.parent, minute_of(row)?))
}

impl Hit<'_> {
    /// `None` for a file without a time.
    fn group(&self) -> Option<Group> {
        group_of(self.part, self.entry.row)
    }
}

/// What [`find`] found.
#[derive(Debug)]
pub struct Matches<'a> {
    /// The best first.
    pub hits: Vec<Hit<'a>>,
    /// For each span the number of all files in it that match, also of those not among the hits.
    pub counts: Vec<usize>,
}

/// The later of the two dates of a file; `None` when the system tells neither.
pub fn time_of(entry: &Entry) -> Option<i64> {
    time_of_row(entry.row)
}

fn time_of_row(row: &Row) -> Option<i64> {
    // `NO_DATE` is less than any date.
    Some(row.modified.max(row.created)).filter(|time| *time != NO_DATE)
}

/// The files whose name matches `text`, best first: by score, then [`time_of`], then name, then
/// path. A mass ([`MassKey`]) is one hit, its best. At most [`MAX_HITS`], and beside them all that
/// match among the files at the paths `opened`, which are in no mass. A text without a word
/// ([`has_word`]) matches every file with [`Score::NONE`], so the newest come first. `only` leaves
/// out hits, but changes neither the counts nor whether typos are forgiven.
///
/// Every word must stand in the name, or start a word there that is written in the other script,
/// Latin or Cyrillic. Only when no file has them all, one typo in each word of 4 letters or more
/// that is no number is forgiven, but then only in the script it is typed in. When `text`
/// holds a `/` (on Windows also a `\`), what follows the last one is searched in the name and what
/// comes before it in the names of the folders on the way to the file, from the top of the disk.
///
/// `keep` tells which files may be found at all. `wanted` is asked again and again, from several
/// threads: once it says no, the search stops and the answer is `None`.
pub fn find<'a>(
    index: &'a FileIndex,
    text: &str,
    spans: &Spans,
    only: Option<&Only>,
    opened: &HashSet<PathBuf>,
    keep: &(dyn Fn(&Entry) -> bool + Sync),
    wanted: &(dyn Fn() -> bool + Sync),
) -> Option<Matches<'a>> {
    let query = FileQuery::new(text);
    let mut search = Search {
        query: &query,
        typos: false,
        spans,
        only,
        opened,
        keep,
        wanted,
    };
    let matches = search.run(index)?;
    if matches.counts.iter().any(|count| *count > 0) || !query.may_have_typos() {
        return Some(matches);
    }
    search.typos = true;
    search.run(index)
}

/// The score that [`find`] gives each of the files at `paths` for `text` in an index of these files
/// alone: with typos only when none matches without, and [`Score::NONE`] for a text without a word.
/// Looks at no disk.
pub(crate) fn score_paths(text: &str, paths: &[&Path]) -> Vec<Option<Score>> {
    let query = FileQuery::new(text);
    if !query.has_word() {
        return vec![Some(Score::NONE); paths.len()];
    }
    let score = |typos| -> Vec<Option<Score>> {
        let scores = paths.iter().map(|path| query.score_path(path, typos));
        scores.collect()
    };
    let exact = score(false);
    if exact.iter().any(Option::is_some) || !query.may_have_typos() {
        return exact;
    }
    score(true)
}

/// Whether [`find`] reads a word in `text`, for the name or for the folders. Punctuation alone can
/// be one, as in "++", but a slash is none.
pub fn has_word(text: &str) -> bool {
    FileQuery::new(text).has_word()
}

/// A typed text as [`find`] reads it.
struct FileQuery {
    name: Query,
    /// Blank when the folders do not matter.
    folders: Query,
}

impl FileQuery {
    fn new(text: &str) -> Self {
        let (folders, name) = match text.rfind(is_separator) {
            Some(end) => (&text[..end], &text[end..]),
            None => ("", text),
        };
        // Only punctuation, as in "~/report" and "../report", names no folder.
        let folders = words(folders).next().map_or("", |_| folders);
        Self {
            name: Query::new(name.trim_start_matches(is_separator)),
            folders: Query::new(folders),
        }
    }

    fn has_word(&self) -> bool {
        self.words().next().is_some()
    }

    fn words(&self) -> impl Iterator<Item = &str> {
        self.name.words().chain(self.folders.words())
    }

    fn may_have_typos(&self) -> bool {
        self.words().any(may_have_typo)
    }

    /// The score of a file from its folded name and that of the way to it, which is `None` when the
    /// folders do not matter.
    fn score(&self, in_folders: Option<Score>, name: &str, typos: bool) -> Option<Score> {
        let in_name = score_file(&self.name, name, typos)?;
        Some(match in_folders {
            Some(score) if self.name.words().len() == 0 => score,
            Some(score) => score.and(in_name),
            None => in_name,
        })
    }

    fn score_path(&self, path: &Path, typos: bool) -> Option<Score> {
        let folder_words = self.folders.words().len();
        let in_folders = if folder_words > 0 {
            let mut best = vec![0; folder_words];
            for name in path.parent()? {
                let name = fold(&name.to_string_lossy());
                match_folder(&self.folders, &name, typos, &mut best);
            }
            Some(score_folders(&best)?)
        } else {
            None
        };
        let name = fold(&path.file_name()?.to_string_lossy());
        self.score(in_folders, &name, typos)
    }
}

struct Search<'s> {
    query: &'s FileQuery,
    typos: bool,
    spans: &'s Spans,
    only: Option<&'s Only>,
    opened: &'s HashSet<PathBuf>,
    keep: &'s (dyn Fn(&Entry) -> bool + Sync),
    wanted: &'s (dyn Fn() -> bool + Sync),
}

/// One block of names, the piece between two questions whether the search is still wanted.
struct Piece<'a> {
    part: &'a RootFiles,
    block: &'a Block,
    /// The number of the first entry.
    first: usize,
    /// The place of the part in the index.
    place: usize,
    /// The number of the folder of the one mass that is asked for.
    mass_folder: Option<u32>,
}

impl Search<'_> {
    fn run<'a>(&self, index: &'a FileIndex) -> Option<Matches<'a>> {
        let mut folders = Vec::new();
        if self.query.folders.words().len() > 0 {
            for part in index.parts() {
                folders.push(self.score_folders_of(part)?);
            }
        }
        let opened_names: HashSet<&OsStr> = self
            .opened
            .iter()
            .filter_map(|path| path.file_name())
            .filter(|name| {
                score_file(&self.query.name, &fold(&name.to_string_lossy()), self.typos).is_some()
            })
            .collect();
        let pieces: Vec<Piece> = index
            .parts()
            .iter()
            .enumerate()
            .flat_map(|(place, part)| {
                let mass_folder = match self.only {
                    Some(Only::Mass(key)) => folder_number(part, &key.folder),
                    _ => None,
                };
                part.blocks
                    .iter()
                    .enumerate()
                    .map(move |(number, block)| Piece {
                        part,
                        block,
                        first: number * BLOCK,
                        place,
                        mass_folder,
                    })
            })
            .collect();

        let next = AtomicUsize::new(0);
        let found = in_threads(pieces.len(), || {
            let mut matcher = self.typos.then(|| self.matcher());
            let mut best = Best::new(self.spans, !matches!(self.only, Some(Only::Mass(_))));
            loop {
                let number = next.fetch_add(1, atomic::Ordering::Relaxed);
                let Some(piece) = pieces.get(number) else {
                    return Some(best);
                };
                if !(self.wanted)() {
                    return None;
                }
                let folders = folders.get(piece.place).map(Vec::as_slice);
                let members =
                    self.search_piece(piece, folders, &opened_names, matcher.as_mut(), &mut best);
                if best.folds && !members.is_empty() {
                    best.members.push((number, members));
                }
            }
        })?;
        let mut best = found.into_iter().reduce(Best::merged)?;
        best.cut();
        if best.folds {
            let members = std::mem::take(&mut best.members);
            let mut groups: Vec<Group> = best.hits.iter().filter_map(Hit::group).collect();
            groups.sort_unstable();
            groups.dedup();
            let counts = self.count_members(index, &pieces, &members, &groups)?;
            fold_masses(&mut best.hits, |group, _| {
                groups
                    .binary_search(&group)
                    .map_or(0, |place| counts[place])
            });
        }
        Some(best.finish())
    }

    /// How many of the `members`, given by the number of their piece and their places in it, are in
    /// each of the `groups`, which are sorted.
    fn count_members(
        &self,
        index: &FileIndex,
        pieces: &[Piece],
        members: &[(usize, Vec<u16>)],
        groups: &[Group],
    ) -> Option<Vec<usize>> {
        let parts = index.parts().iter();
        let mut has_group: Vec<_> = parts.map(|part| vec![false; part.folders.len()]).collect();
        for (part, folder, _) in groups {
            has_group[*part][*folder as usize] = true;
        }
        let next = AtomicUsize::new(0);
        let counted = in_threads(members.len(), || {
            let mut counts = vec![0; groups.len()];
            while let Some((number, places)) =
                members.get(next.fetch_add(1, atomic::Ordering::Relaxed))
            {
                if !(self.wanted)() {
                    return None;
                }
                let piece = &pieces[*number];
                let has_group = &has_group[piece.place];
                for row in places.iter().map(|at| &piece.block.rows[usize::from(*at)]) {
                    if has_group[row.parent as usize]
                        && let Some(group) = group_of(piece.place, row)
                        && let Ok(found) = groups.binary_search(&group)
                    {
                        counts[found] += 1;
                    }
                }
            }
            Some(counts)
        })?;
        counted.into_iter().reduce(added)
    }

    /// Lets through every name that can match with typos, and more; [`score_file`] decides. Without
    /// typos that alone is faster.
    fn matcher(&self) -> Matcher {
        let patterns: Vec<_> = (self.query.name)
            .words()
            .map(|word| {
                let config = PatternConfig::default();
                let config = if may_have_typo(word) {
                    config.matching(Some(Matching::Fuzzy)).max_typos(Some(1))
                } else {
                    config.matching(Some(Matching::Substring))
                };
                Pattern::new(word, config)
            })
            .collect();
        let config = Config::default()
            .casing(CaseMatching::Ignore)
            .sort(SortStrategy::IndexAsc);
        Matcher::from_patterns(&patterns, &config)
    }

    /// Gives the places of the files that may be in a mass.
    fn search_piece<'a>(
        &self,
        piece: &Piece<'a>,
        folders: Option<&[Option<Score>]>,
        opened_names: &HashSet<&OsStr>,
        matcher: Option<&mut Matcher>,
        best: &mut Best<'a>,
    ) -> Vec<u16> {
        let block = piece.block;
        let mut members = Vec::new();
        let mut check = |place: usize| {
            let in_folders = match folders {
                Some(scores) => match scores[block.rows[place].parent as usize] {
                    Some(score) => Some(score),
                    None => return,
                },
                None => None,
            };
            let name = block.folded(place);
            let Some(score) = self.query.score(in_folders, name, self.typos) else {
                return;
            };
            let Some(entry) = piece.part.entry(piece.first + place) else {
                return;
            };
            if !(self.keep)(&entry) {
                return;
            }
            let span = self.spans.of(time_of(&entry));
            best.counts[span] += 1;
            let is_asked_for = match self.only {
                None => true,
                Some(Only::Span(number)) => *number == span,
                Some(Only::Mass(key)) => {
                    piece.mass_folder == Some(entry.folder_number())
                        && minute_of(entry.row) == Some(key.minute)
                }
            };
            if !is_asked_for {
                return;
            }
            let hit = Hit {
                entry,
                score,
                span,
                mass: None,
                part: piece.place,
            };
            let is_opened = !opened_names.is_empty()
                && opened_names.contains(entry.name())
                && self.opened.contains(&entry.path());
            if !is_opened {
                members.push(place as u16);
            } else if matches!(self.only, Some(Only::Mass(_))) {
                return;
            }
            if is_opened || best.has_room_for(&hit) {
                best.add(hit, is_opened);
            }
        };
        let places = 0..block.rows.len();
        match matcher {
            Some(matcher) => {
                let names: Vec<&str> = places.map(|place| block.folded(place)).collect();
                for found in matcher.match_list(&names) {
                    check(found.index as usize);
                }
            }
            None => places.for_each(check),
        }
        members
    }

    /// How well the way to each folder of `part` matches, by folder number.
    fn score_folders_of(&self, part: &RootFiles) -> Option<Vec<Option<Score>>> {
        let query = &self.query.folders;
        let words = query.words().len();
        let mut best = vec![0; words * part.folders.len()];
        for name in part.root.iter() {
            let name = fold(&name.to_string_lossy());
            match_folder(query, &name, self.typos, &mut best[..words]);
        }
        for (number, folder) in part.folders.iter().enumerate().skip(ROOT as usize + 1) {
            if number.is_multiple_of(BLOCK) && !(self.wanted)() {
                return None;
            }
            // A folder always has a higher number than the one it is in.
            let (before, own) = best.split_at_mut(number * words);
            let parent = folder.parent as usize * words;
            own[..words].copy_from_slice(&before[parent..parent + words]);
            let name = fold(&folder.name.to_string_lossy());
            match_folder(query, &name, self.typos, &mut own[..words]);
        }
        Some(best.chunks(words).map(score_folders).collect())
    }
}

/// Runs `work` on as many threads as `pieces` blocks are worth, on this one too, and gives what
/// each returned; `None` when one of them did.
fn in_threads<T: Send>(pieces: usize, work: impl Fn() -> Option<T> + Sync) -> Option<Vec<T>> {
    let threads = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(MAX_THREADS)
        .min(pieces.div_ceil(BLOCKS_PER_THREAD));
    thread::scope(|scope| {
        // A thread that cannot start is no loss: the others take its pieces.
        let others: Vec<_> = (1..threads)
            .filter_map(|_| thread::Builder::new().spawn_scoped(scope, &work).ok())
            .collect();
        let own = work();
        let others = others.into_iter().map(|other| {
            other
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        });
        std::iter::once(own).chain(others).collect()
    })
}

/// The number of the folder at `path` in `part`; `None` when it holds no entries there.
fn folder_number(part: &RootFiles, path: &Path) -> Option<u32> {
    let mut names = path.strip_prefix(&part.root).ok()?.iter().peekable();
    let mut found = ROOT;
    // A folder always has a higher number than the one it is in.
    for (number, folder) in part.folders.iter().enumerate().skip(ROOT as usize + 1) {
        if folder.parent == found && names.next_if(|name| **name == *folder.name).is_some() {
            found = number as u32;
        }
    }
    names.peek().is_none().then_some(found)
}

fn added(mut counts: Vec<usize>, others: Vec<usize>) -> Vec<usize> {
    for (count, other) in counts.iter_mut().zip(others) {
        *count += other;
    }
    counts
}

/// The best hits so far, and the counts of all.
struct Best<'a> {
    /// Whether masses become one hit.
    folds: bool,
    /// All that can still be in the answer, and more.
    hits: Vec<Hit<'a>>,
    /// The number of `hits` at which they are cut next.
    full: usize,
    /// The group of the last hits, and the place of the first of them in `hits`. The files of a
    /// folder mostly come one after another, so most of a mass never fills `hits`.
    run: Option<(Group, usize)>,
    /// Whether the run is a mass: then only its best is in `hits`.
    is_mass: bool,
    /// No hit after this one can be in the answer.
    last: Option<Hit<'a>>,
    opened: Vec<Hit<'a>>,
    counts: Vec<usize>,
    /// What may be in a mass, for [`Search::count_members`].
    members: Vec<(usize, Vec<u16>)>,
}

impl<'a> Best<'a> {
    fn new(spans: &Spans, folds: bool) -> Self {
        Self {
            folds,
            hits: Vec::new(),
            full: 2 * MAX_HITS,
            run: None,
            is_mass: false,
            last: None,
            opened: Vec::new(),
            counts: vec![0; spans.count()],
            members: Vec::new(),
        }
    }

    fn has_room_for(&self, hit: &Hit) -> bool {
        self.last.is_none_or(|last| order(hit, &last).is_lt())
    }

    fn add(&mut self, hit: Hit<'a>, is_opened: bool) {
        if is_opened {
            self.opened.push(hit);
            return;
        }
        if self.folds && self.joins_mass(&hit) {
            return;
        }
        self.hits.push(hit);
        if self.hits.len() == self.full {
            self.cut();
            self.full = 2 * self.hits.len().max(MAX_HITS);
            self.run = None;
        }
    }

    /// Whether `hit` belongs to the run and that is a mass: its best is kept then.
    fn joins_mass(&mut self, hit: &Hit<'a>) -> bool {
        let group = hit.group();
        let start = match self.run {
            Some((of, start)) if group == Some(of) => start,
            _ => {
                self.run = group.map(|group| (group, self.hits.len()));
                self.is_mass = false;
                return false;
            }
        };
        if !self.is_mass && self.hits.len() - start < MAX_LOOSE {
            return false;
        }
        if !self.is_mass {
            let best = self.hits.drain(start..).min_by(order);
            self.hits.extend(best);
            self.is_mass = true;
        }
        if order(hit, &self.hits[start]).is_lt() {
            self.hits[start] = *hit;
        }
        true
    }

    /// Drops what cannot be in the answer. The best of a group is in it, folded or not, unless
    /// [`MAX_HITS`] others are better; so what comes after the best of that many groups is not.
    fn cut(&mut self) {
        if !self.folds {
            keep_best(&mut self.hits, MAX_HITS);
            self.last = self.hits.get(MAX_HITS - 1).copied();
            return;
        }
        let mut firsts = fold_masses(&mut self.hits, |_, count| count);
        if firsts.len() >= MAX_HITS {
            let (_, last, _) = firsts.select_nth_unstable_by(MAX_HITS - 1, order);
            self.hits.retain(|hit| order(hit, last).is_le());
            self.last = Some(*last);
        }
    }

    fn merged(mut self, other: Self) -> Self {
        self.hits.extend(other.hits);
        self.opened.extend(other.opened);
        self.counts = added(self.counts, other.counts);
        self.members.extend(other.members);
        self
    }

    fn finish(mut self) -> Matches<'a> {
        keep_best(&mut self.hits, MAX_HITS);
        self.hits.extend(self.opened);
        self.hits.sort_unstable_by(order);
        Matches {
            hits: self.hits,
            counts: self.counts,
        }
    }
}

/// Leaves of each group with more than [`MAX_LOOSE`] files only the best hit, and gives the best of
/// every group; a file without a time is one by itself. `count` tells how many files a group has,
/// from the number of its `hits`.
fn fold_masses<'a>(hits: &mut Vec<Hit<'a>>, count: impl Fn(Group, usize) -> usize) -> Vec<Hit<'a>> {
    // Stable, as that is fast for the order of the index.
    hits.sort_by_key(Hit::group);
    let mut left = Vec::with_capacity(hits.len());
    let mut firsts = Vec::new();
    for hits in hits.chunk_by(|a, b| a.group().is_some() && a.group() == b.group()) {
        let count = hits[0].group().map_or(0, |group| count(group, hits.len()));
        let best = hits.iter().copied().min_by(order);
        firsts.extend(best);
        if count > MAX_LOOSE {
            let mass = Some(count);
            left.extend(best.map(|best| Hit { mass, ..best }));
        } else {
            left.extend_from_slice(hits);
        }
    }
    *hits = left;
    firsts
}

fn keep_best(hits: &mut Vec<Hit>, count: usize) {
    hits.sort_unstable_by(order);
    hits.truncate(count);
}

/// The better hit first. Two files are never equal, so the order does not hang on that of the
/// walk.
fn order(a: &Hit, b: &Hit) -> Ordering {
    let cheap = |hit: &Hit| Reverse((hit.score, time_of(&hit.entry)));
    cheap(a)
        .cmp(&cheap(b))
        .then_with(|| a.entry.folded().cmp(b.entry.folded()))
        .then_with(|| a.entry.path().cmp(&b.entry.path()))
}

#[cfg(test)]
mod measure;

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use super::super::kind::FileKind;
    use super::super::{Found, RootFilesBuilder};
    use super::*;
    use crate::service::score::score;
    use crate::service::tests::item;

    fn file(path: impl Into<PathBuf>, modified: i64) -> Found {
        Found {
            path: path.into(),
            modified: Some(modified),
            created: None,
            size: 1,
            kind: FileKind::Other,
            is_package: false,
            cloud_only: false,
        }
    }

    fn index(root: &str, files: impl IntoIterator<Item = Found>) -> FileIndex {
        let mut builder = RootFilesBuilder::new(root.into(), usize::MAX);
        builder.add(files);
        FileIndex::default().with_part(Arc::new(builder.finish()))
    }

    fn named(names: &[&str]) -> FileIndex {
        index("/r", names.iter().map(|name| file(format!("/r/{name}"), 0)))
    }

    fn paths(hits: &[Hit]) -> Vec<String> {
        let path = |hit: &Hit| hit.entry.path().to_string_lossy().replace('\\', "/");
        hits.iter().map(path).collect()
    }

    fn all<'a>(index: &'a FileIndex, text: &str) -> Vec<Hit<'a>> {
        find(
            index,
            text,
            &Spans::default(),
            None,
            &HashSet::new(),
            &|_| true,
            &|| true,
        )
        .unwrap()
        .hits
    }

    /// Whether `text` finds a file called `name`.
    fn finds(text: &str, name: &str) -> bool {
        !all(&named(&[name]), text).is_empty()
    }

    #[test]
    fn a_name_is_found_in_any_spelling() {
        for (text, name) in [
            ("ОТЧЁТ", "мой отчет.pdf"),
            ("отчет", "Отчёт.pdf"),
            ("отчет", "Отче\u{308}т.pdf"),
            ("йод", "И\u{306}од"),
            ("и\u{306}од", "Йод"),
            ("їжак", "І\u{308}жак"),
            ("і\u{308}жак", "Їжак"),
            ("resume", "Résumé.pdf"),
            ("re\u{301}sume\u{301}", "Résumé.pdf"),
            ("résumé", "Re\u{301}sume\u{301}.pdf"),
            ("résumé", "resume.pdf"),
            ("muller", "Müller"),
            ("ганок", "Ґанок"),
            ("ґанок", "ганок"),
            ("strasse", "Hauptstraße"),
            ("crab 🦀", "🦀 crab"),
        ] {
            assert!(finds(text, name), "{text:?} in {name:?}");
        }
        for (text, name) in [("иод", "Йод"), ("a", "а"), ("іжа", "їжа")] {
            assert!(!finds(text, name), "{text:?} in {name:?}");
        }
    }

    #[test]
    fn scored_by_their_paths_files_get_what_the_search_gives_them() {
        let known = [
            "/r/Work/Отчёт за май.pdf",
            "/r/Work/report 2024.pdf",
            "/r/old/deep/Report.txt",
            "/r/old/reprot.txt",
            "/r/notes.md",
        ];
        let index = index("/r", known.map(|path| file(path, 0)));
        let known = known.map(Path::new);
        for (text, found) in [
            ("report", 2),
            ("REP", 3),
            ("repotr", 2),
            ("report 2025", 0),
            ("otchet", 1),
            ("work/", 2),
            ("work/report", 1),
            ("wrok/reprot", 1),
            ("r old/rep", 2),
            ("nowhere/report", 0),
            ("~/report", 2),
            ("../", 5),
            ("rprt", 0),
            ("", 5),
            ("  ", 5),
            ("++", 0),
        ] {
            let hits = all(&index, text);
            let searched = known.map(|path| {
                let hit = hits.iter().find(|hit| hit.entry.path() == path);
                hit.map(|hit| hit.score)
            });
            assert_eq!(score_paths(text, &known), searched, "{text:?}");
            assert_eq!(hits.len(), found, "{text:?}");
        }
    }

    #[test]
    fn every_word_must_match_in_any_order() {
        let index = named(&["Отчёт за июль 2024.pdf", "Отчёт за май.pdf"]);
        for text in ["отчет июль", "июль отчет", "2024 июл отч", "  июль.pdf "]
        {
            assert_eq!(paths(&all(&index, text)), ["/r/Отчёт за июль 2024.pdf"]);
        }
        assert!(all(&index, "июль май").is_empty());
    }

    #[test]
    fn scattered_letters_and_initials_find_nothing() {
        for (text, name) in [
            ("план", "п-л-а-н"),
            ("plan", "people and names"),
            ("vsc", "Visual Studio Code"),
            ("code", "Chronodex"),
            ("cdoe", "chronodeoxe"),
        ] {
            assert!(!finds(text, name), "{text:?} in {name:?}");
        }
        assert!(finds("план", "мойплан"));
    }

    #[test]
    fn one_typo_from_four_letters() {
        for (text, found) in [
            ("p", true),
            ("pa", true),
            ("ps", false),
            ("pra", false),
            ("pst", false),
            ("prak", true),
            ("pakr", true),
            ("paark", true),
            ("prk", false),
            ("pxrk", true),
            ("pxxk", false),
        ] {
            assert_eq!(finds(text, "city park.txt"), found, "{text}");
        }
        for text in ["докмент", "доокумент", "дакумент", "докуметн"]
        {
            assert!(finds(text, "мой документ"), "{text}");
        }
        assert!(!finds("окумннт", "мой документ"), "not inside a word");
        assert!(finds("plan", "p l a n plna"), "scattered, but a typo too");
    }

    #[test]
    fn typos_count_only_when_nothing_matches_without() {
        let index = named(&["report", "reprot"]);
        assert_eq!(paths(&all(&index, "report")), ["/r/report"]);
        assert_eq!(all(&index, "repart").len(), 1);
        let one = named(&["reprot"]);
        assert_eq!(paths(&all(&one, "report")), ["/r/reprot"]);
        // A short word next to one with a typo must still stand as it is.
        let both = named(&["my report", "a report"]);
        assert_eq!(paths(&all(&both, "my repotr")), ["/r/my report"]);
    }

    #[test]
    fn a_match_across_scripts_comes_right_after_the_same_one_as_typed() {
        let index = named(&[
            "мой договор",
            "my dogovor",
            "договор",
            "dogovor",
            "договор 1",
            "dogovor 1",
            "xdogovor",
        ]);
        let latin = [
            "/r/dogovor",
            "/r/договор",
            "/r/dogovor 1",
            "/r/договор 1",
            "/r/my dogovor",
            "/r/мой договор",
        ];
        assert_eq!(paths(&all(&index, "dogovor"))[..6], latin);
        assert_eq!(paths(&all(&index, "dogovor"))[6..], ["/r/xdogovor"]);
        let cyrillic = [1, 0, 3, 2, 5, 4].map(|place| latin[place]);
        assert_eq!(paths(&all(&index, "договор")), cyrillic);
    }

    #[test]
    fn each_word_may_be_in_its_own_script() {
        let name = "Договор rent 2024.pdf";
        for text in [
            "dogovor rent",
            "rent dogovor",
            "договор rent",
            "dogovor 2024.pdf",
        ] {
            assert!(finds(text, name), "{text}");
        }
        assert!(!finds("dogovor smeta", name));
        assert!(finds("dogovor smeta", "Смета и договор"));
    }

    #[test]
    fn a_short_word_across_scripts_is_a_whole_word_beside_a_longer_one() {
        for (text, name, found) in [
            ("otchet za iyul", "Отчёт за июль 2024.pdf", true),
            ("dogovor na arendu", "Договор на аренду.pdf", true),
            ("отчет за июль", "otchet_za_iyul.pdf", true),
            ("заявка в жек", "zayavka-v-zhek.pdf", true),
            ("za otchet", "Отчёт за.pdf", true),
            ("otchet za", "Отчёт заявка.pdf", false),
            ("otchet za", "Отчёт за2.pdf", false),
            ("otchet za", "Отчёт 2за.pdf", false),
            ("otchet za", "Отчёт из-за.pdf", true),
            ("отчет на", "otchet final.pdf", false),
            ("otchet yo", "Отчёт е.pdf", false),
            ("dogovor o", "Договор ООО.pdf", false),
            ("отчет о", "otchet ooo.pdf", false),
            ("kvitantsiya zh", "Квитанция ЖКХ.pdf", false),
            ("mama i ya", "Мама и я.jpg", true),
            ("отчет ь", "otchet.pdf", false),
            ("za na", "за на.pdf", false),
            ("za 2024", "за 2024.pdf", false),
            ("lot no", "Лот но.pdf", false),
            ("na dogovor", "на.pdf", false),
        ] {
            assert_eq!(finds(text, name), found, "{text} in {name}");
        }
    }

    #[test]
    fn a_short_word_across_scripts_needs_the_longer_one_beside_it_in_its_part() {
        let index = index("/r", [file("/r/за отчёт/на", 0)]);
        assert_eq!(all(&index, "za otchet/на").len(), 1);
        assert!(all(&index, "otchet/na").is_empty());
    }

    #[test]
    fn letters_that_melt_together_still_count() {
        for (text, name, found) in [
            ("ooo romashka", "Договор ООО Ромашка.pdf", true),
            ("ооо", "ooo.pdf", true),
            ("fio", "ФИО.xlsx", true),
            ("фио", "fio.xlsx", true),
            ("ooo", "Договор о доме.pdf", false),
            ("био", "z2bio.tmp", false),
            ("fio", "мои_ФИО2.xlsx", true),
            ("ooo", "оо.pdf", false),
            ("fio", "фе.pdf", false),
            ("фио", "fee.pdf", false),
            ("ель", "el camino.pdf", false),
            ("yes", "ес.pdf", false),
        ] {
            assert_eq!(finds(text, name), found, "{text} in {name}");
        }
    }

    #[test]
    fn a_number_may_follow_a_whole_word_across_scripts() {
        for (text, name, found) in [
            ("foto", "Фото1.jpg", true),
            ("plan", "План2.docx", true),
            ("dom", "мой_Дом2.jpg", true),
            ("фото", "foto1.jpg", true),
            ("dom2", "Дом2.jpg", true),
            ("dom2", "Дом21.jpg", false),
            ("dom", "Домик1.jpg", false),
            ("dom", "2024дом.jpg", true),
            ("дом", "a7dom3.tmp", false),
            ("дом", "dom3f9.tmp", false),
            ("дом", "dom12-3f.tmp", true),
        ] {
            assert_eq!(finds(text, name), found, "{text} in {name}");
        }
    }

    #[test]
    fn a_number_gets_no_typo() {
        for (text, name, found) in [
            ("отчет 2025", "Отчёт 2024.pdf", false),
            ("invoice 1235", "invoice 1234.pdf", false),
            ("20245", "2024.pdf", false),
            ("invocie 1234", "invoice 1234.pdf", true),
            ("invocie 1235", "invoice 1234.pdf", false),
            ("a12345", "a12346.pdf", true),
        ] {
            assert_eq!(finds(text, name), found, "{text} in {name}");
        }
    }

    #[test]
    fn a_soft_sign_before_o_is_found_with_and_without_a_y() {
        for (cyrillic, latin) in [
            ("Бульон", "bulyon"),
            ("Бульон", "bulon"),
            ("Батальон", "batalyon"),
            ("Батальон", "batalon"),
            ("Павильон", "pavilion"),
            ("Сьогодні", "syohodni"),
        ] {
            let found = [finds(latin, cyrillic), finds(cyrillic, latin)];
            assert_eq!(found, [true, true], "{cyrillic} and {latin}");
        }
    }

    #[test]
    fn an_apostrophe_does_not_end_a_word_across_scripts() {
        for (text, name, found) in [
            ("письмо", "pis'mo.pdf", true),
            ("объявление", "ob'yavlenie.doc", true),
            ("объявление", "ob’yavlenie.doc", true),
            ("ob'yavlenie", "Объявление.doc", true),
            ("ob’yavlenie", "Объявление.doc", true),
            ("ob'yavlenie", "ob'yavlenie.doc", true),
            ("ob'yavlenie", "Явление.doc", false),
            ("комп'ютер", "kompyuter.jpg", true),
            ("комп'ютер", "Комп'ютер.jpg", true),
            ("иван", "ivan's photo.jpg", true),
            ("dom", "дом'як.jpg", false),
        ] {
            assert_eq!(finds(text, name), found, "{text} in {name}");
        }
        let index = named(&["комп'ютер", "компютер 1"]);
        let whole = all(&index, "kompyuter");
        assert_eq!(paths(&whole), ["/r/комп'ютер", "/r/компютер 1"]);
        let one = |name: &str| all(&named(&[name]), "kompyuter")[0].score;
        assert_eq!(one("комп'ютер"), one("компютер"));
        assert!(one("комп'ютер") > one("компютер 1"));
    }

    #[test]
    fn a_row_stays_while_a_word_is_typed() {
        for (text, name, from) in [
            ("informatsiya", "Информация", 6),
            ("vozdukh", "Воздух", 6),
            ("tovarishch", "Товарищ", 6),
            ("tovarisch", "Товарищ", 6),
            ("solovyov", "Соловьёв", 6),
            ("grigoriev", "Григорьев", 6),
            ("batalyon", "Батальон", 6),
            ("skidochnaya", "Скидочная", 6),
            ("instruktsiya", "Инструкция", 6),
        ] {
            for end in from..=text.len() {
                assert!(finds(&text[..end], name), "{}", &text[..end]);
            }
        }
        for (text, name) in [
            ("sok", "сох"),
            ("pottery", "потерять"),
            ("tovarisk", "Товарищ"),
        ] {
            assert!(!finds(text, name), "{text} in {name}");
        }
    }

    #[test]
    fn no_typos_beside_a_match_across_scripts() {
        let index = named(&["договор", "dogovar"]);
        assert_eq!(paths(&all(&index, "dogovor")), ["/r/договор"]);
        let typo = named(&["dogovar"]);
        assert_eq!(paths(&all(&typo, "dogovor")), ["/r/dogovar"]);
        assert!(!finds("dogvoor", "договор"));
    }

    #[test]
    fn a_name_scores_as_the_title_of_an_app() {
        for (text, name) in [
            ("report", "Report"),
            ("rep", "Report"),
            ("port", "Report"),
            ("july rep", "Report July"),
            ("reprot", "Report"),
        ] {
            let app = score(text, &item("k", name, &[]));
            assert_eq!(Some(all(&named(&[name]), text)[0].score), app, "{text}");
        }
    }

    #[test]
    fn the_better_then_the_later_file_comes_first() {
        let index = index(
            "/r",
            [
                file("/r/my plan", 9),
                file("/r/b/plan b", 1),
                file("/r/a/plan b", 1),
                file("/r/plan a", 1),
                Found {
                    created: Some(5),
                    ..file("/r/plan z", 2)
                },
                file("/r/plan", 0),
                file("/r/airplane", 99),
            ],
        );
        assert_eq!(
            paths(&all(&index, "plan")),
            [
                "/r/plan",
                "/r/plan z",
                "/r/plan a",
                "/r/a/plan b",
                "/r/b/plan b",
                "/r/my plan",
                "/r/airplane",
            ]
        );
    }

    /// Enough files for several blocks and threads, most of them alike, but no mass.
    fn many() -> Vec<Found> {
        (0..12 * BLOCK as i64)
            .map(|n| file(format!("/r/{}/xplan {}", n / 18, n % 50), n % 3))
            .collect()
    }

    #[test]
    fn a_whole_word_is_never_lost_among_many() {
        let mut files = many();
        files.push(file("/r/deep/plan", -1));
        files.insert(0, file("/r/deep/the plan", -1));
        let index = index("/r", files);
        let hits = all(&index, "plan");
        assert_eq!(hits.len(), MAX_HITS);
        assert_eq!(paths(&hits)[..2], ["/r/deep/plan", "/r/deep/the plan"]);
    }

    #[test]
    fn the_order_of_the_walk_does_not_matter() {
        let files = many();
        let expected = paths(&all(&index("/r", files.clone()), "plan"));
        let reversed = index("/r", files.iter().rev().cloned());
        assert_eq!(paths(&all(&reversed, "plan")), expected);
        let (odd, even): (Vec<_>, Vec<_>) =
            (files.iter().enumerate()).partition(|(place, _)| place % 2 == 1);
        let mixed = odd.into_iter().chain(even).map(|(_, file)| file.clone());
        assert_eq!(paths(&all(&index("/r", mixed), "plan")), expected);
        assert_eq!(expected.len(), MAX_HITS);
    }

    #[test]
    fn matching_files_opened_before_are_never_cut_off() {
        let mut files = many();
        files.push(file("/r/old/airplane", -9));
        files.push(file("/r/old/other", -9));
        files.push(file("/r/new/airplane", -9));
        let index = index("/r", files);
        let find = |opened: &[&str]| {
            let opened = opened.iter().map(PathBuf::from).collect();
            paths(
                &find(
                    &index,
                    "plan",
                    &Spans::default(),
                    None,
                    &opened,
                    &|_| true,
                    &|| true,
                )
                .unwrap()
                .hits,
            )
        };
        let best = find(&[]);
        assert!(!best.iter().any(|path| path.ends_with("airplane")));

        let hits = find(&["/r/old/airplane", "/r/old/other", "/gone/airplane"]);
        assert_eq!(hits.len(), MAX_HITS + 1);
        assert_eq!(hits[..MAX_HITS], best);
        assert_eq!(hits[MAX_HITS], "/r/old/airplane");
    }

    #[test]
    fn a_file_opened_before_is_not_shown_twice() {
        let files = (0..2 * MAX_HITS as i64).map(|n| file(format!("/r/plan {n}"), 60 * n));
        let index = index("/r", files);
        let best = paths(&all(&index, "plan"));
        let opened = HashSet::from([PathBuf::from(&best[0])]);
        let hits = paths(
            &find(
                &index,
                "plan",
                &Spans::default(),
                None,
                &opened,
                &|_| true,
                &|| true,
            )
            .unwrap()
            .hits,
        );
        assert_eq!(hits.len(), MAX_HITS + 1);
        assert_eq!(hits[..MAX_HITS], best);
        assert_ne!(hits[MAX_HITS], best[0]);
    }

    #[test]
    fn many_matching_files_opened_before_leave_room_for_the_others() {
        let count = MAX_HITS + 50;
        let old = (0..count).map(|n| format!("/r/old/airplane {n}"));
        let opened: HashSet<PathBuf> = old.map(PathBuf::from).collect();
        let mut files = many();
        files.extend(opened.iter().map(|path| file(path, -9)));
        let index = index("/r", files);
        let hits = find(
            &index,
            "plan",
            &Spans::default(),
            None,
            &opened,
            &|_| true,
            &|| true,
        )
        .unwrap()
        .hits;
        let is_opened = |hit: &&Hit| opened.contains(&hit.entry.path());
        assert_eq!(hits.iter().filter(is_opened).count(), count);
        assert_eq!(hits.len(), count + MAX_HITS);
        assert!(hits.is_sorted_by(|a, b| order(a, b).is_le()));
    }

    #[test]
    fn a_slash_searches_the_folders_too() {
        let index = index(
            "/home/Anna",
            [
                "Документы/Отчёты/май.pdf",
                "Документы/май.pdf",
                "музыка/май.mp3",
                "Документы",
            ]
            .map(|path| file(format!("/home/Anna/{path}"), 0)),
        );
        let deep = "/home/Anna/Документы/Отчёты/май.pdf";
        let flat = "/home/Anna/Документы/май.pdf";
        for (text, expected) in [
            ("документы/май", &[deep, flat][..]),
            ("отчеты документы/май", &[deep]),
            ("/home/anna/Документы/Отчёты/май.pdf", &[deep]),
            ("отчеты/", &[deep]),
            ("отчтеы/май", &[deep]),
            ("dokumenty/май", &[deep, flat]),
            ("otchety dokumenty/may", &[deep]),
            ("анна отчеты/май", &[deep]),
            ("~/документы", &["/home/Anna/Документы"]),
            ("../музыка", &[]),
            ("май/документы", &[]),
            ("отчеты", &[]),
        ] {
            assert_eq!(paths(&all(&index, text)), expected, "{text}");
        }
        assert_eq!(cfg!(windows), all(&index, r"документы\май").len() == 2);
    }

    #[test]
    fn only_the_files_to_keep_are_found() {
        let index = index("/r", many());
        let keep = |entry: &Entry| entry.text() == "xplan 7";
        let hits = find(
            &index,
            "plan",
            &Spans::default(),
            None,
            &HashSet::new(),
            &keep,
            &|| true,
        )
        .unwrap()
        .hits;
        assert!(hits.len() == MAX_HITS && hits.iter().all(|hit| keep(&hit.entry)));
        let none = find(
            &index,
            "plan",
            &Spans::default(),
            None,
            &HashSet::new(),
            &|_| false,
            &|| true,
        );
        assert!(none.unwrap().hits.is_empty());
    }

    #[test]
    fn a_search_that_is_no_longer_wanted_stops() {
        let index = index("/r", many());
        // Once a block in each pass over the names, and in the count of the masses if any matched.
        let pieces = index.len().div_ceil(BLOCK);
        for (text, asked_in_all) in [("plan", 2 * pieces), ("plxn", 2 * pieces)] {
            for limit in [0, 1, 5, asked_in_all - 1, asked_in_all] {
                let asked = AtomicUsize::new(0);
                let wanted = || asked.fetch_add(1, atomic::Ordering::Relaxed) < limit;
                let hits = find(
                    &index,
                    text,
                    &Spans::default(),
                    None,
                    &HashSet::new(),
                    &|_| true,
                    &wanted,
                );
                assert_eq!(
                    hits.is_some(),
                    limit == asked_in_all,
                    "{text} {limit} {asked:?}"
                );
                let asked = asked.into_inner();
                assert!(asked <= limit + MAX_THREADS, "{text} {limit}: {asked}");
            }
        }
    }

    #[test]
    fn a_search_in_folders_that_is_no_longer_wanted_stops() {
        let count = 3 * BLOCK;
        let files = (0..count).map(|n| file(format!("/r/folder {n}/plan"), 0));
        let index = index("/r", files);
        // One question for each block of folders and of files; the root is a folder too.
        let folders = index.parts()[0].folders.len();
        let in_folders = (1..folders).filter(|n| n.is_multiple_of(BLOCK)).count();
        let asked_in_all = in_folders + count.div_ceil(BLOCK);
        assert!(in_folders > 1);
        for (text, passes) in [("folder/plan", 1), ("folder/plxn", 2)] {
            let asked_in_all = passes * asked_in_all + count.div_ceil(BLOCK);
            for limit in [0, 1, in_folders, asked_in_all - 1, asked_in_all] {
                let asked = AtomicUsize::new(0);
                let wanted = || asked.fetch_add(1, atomic::Ordering::Relaxed) < limit;
                let hits = find(
                    &index,
                    text,
                    &Spans::default(),
                    None,
                    &HashSet::new(),
                    &|_| true,
                    &wanted,
                );
                assert_eq!(hits.is_some(), limit == asked_in_all, "{text} {limit}");
                let asked = asked.into_inner();
                assert!(asked <= limit + MAX_THREADS, "{text} {limit}: {asked}");
                if limit < in_folders {
                    assert_eq!(asked, limit + 1, "stops among the folders");
                }
            }
        }
    }

    #[test]
    fn names_of_every_length_match_with_and_without_a_typo() {
        for letters in ["abcdefghij", "абвгдежзик"] {
            for length in (1..=300).chain([1000, 5000]) {
                let name: String = letters.chars().cycle().take(length).collect();
                let index = named(&[&name]);
                let start: String = name.chars().take(12).collect();
                let end: String = name.chars().skip(length.saturating_sub(12)).collect();
                assert_eq!(all(&index, &start).len(), 1, "{length}");
                assert_eq!(all(&index, &end).len(), 1, "{length}");
                assert_eq!(all(&index, &name).len(), 1, "{length}");
                for typo_length in [4, 9, 32] {
                    let mut typo: Vec<char> = name.chars().take(typo_length).collect();
                    if typo.len() == typo_length {
                        typo[2] = '7';
                        let typo: String = typo.into_iter().collect();
                        assert_eq!(all(&index, &typo).len(), 1, "{typo} in {length}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_time_is_in_one_span_whatever_the_cut_points() {
        let (min, max) = (i64::MIN, i64::MAX);
        for (end, starts, expected) in [
            (
                100,
                &[50, 0, -50][..],
                &[
                    (Some(101), 3),
                    (Some(100), 0),
                    (Some(50), 0),
                    (Some(49), 1),
                    (Some(0), 1),
                    (Some(-1), 2),
                    (Some(-50), 2),
                    (Some(-51), 3),
                    (Some(min), 3),
                    (Some(max), 3),
                    (None, 3),
                ][..],
            ),
            (0, &[], &[(Some(0), 0), (Some(1), 0), (None, 0)]),
            // The end is before a start.
            (5, &[10, 3], &[(Some(10), 2), (Some(5), 1), (Some(2), 2)]),
            // Not sorted, then repeated.
            (20, &[0, 10], &[(Some(12), 0), (Some(0), 0), (Some(-1), 2)]),
            (20, &[10, 10, 0], &[(Some(10), 0), (Some(9), 2)]),
            (
                max,
                &[max, min],
                &[
                    (Some(max), 0),
                    (Some(max - 1), 1),
                    (Some(min), 1),
                    (None, 2),
                ],
            ),
            (min, &[max, min], &[(Some(min), 1), (Some(min + 1), 2)]),
        ] {
            let spans = Spans::new(end, starts.to_vec());
            assert_eq!(spans.count(), starts.len() + 1);
            for (time, span) in expected {
                assert_eq!(spans.of(*time), *span, "{time:?} in {starts:?} to {end}");
            }
        }
    }

    #[test]
    fn a_stretch_of_time_holds_both_its_ends_and_no_missing_date() {
        let between = Between { first: -5, last: 7 };
        for (time, is_in) in [(-6, false), (-5, true), (0, true), (7, true), (8, false)] {
            assert_eq!(between.holds(Some(time)), is_in, "{time}");
        }
        let all = Between {
            first: i64::MIN,
            last: i64::MAX,
        };
        assert!(all.holds(Some(i64::MIN)) && all.holds(Some(i64::MAX)));
        assert!(!all.holds(None));
    }

    /// What `text` finds in `index` by `spans`, only that of span `only` if given.
    fn cut<'a>(
        index: &'a FileIndex,
        text: &str,
        spans: &Spans,
        only: Option<usize>,
        opened: &[&str],
    ) -> Matches<'a> {
        let only = only.map(Only::Span);
        let opened = opened.iter().map(PathBuf::from).collect();
        let (keep, wanted) = (|_: &Entry| true, || true);
        find(index, text, spans, only.as_ref(), &opened, &keep, &wanted).unwrap()
    }

    #[test]
    fn matches_are_counted_by_the_later_of_their_dates() {
        let dated = |name: &str, modified, created| Found {
            modified,
            created,
            ..file(format!("/r/{name}"), 0)
        };
        let index = index(
            "/r",
            [
                dated("plan end", Some(100), None),
                dated("plan start", Some(50), Some(-7)),
                dated("plan created", Some(-7), Some(60)),
                dated("plan before", Some(49), None),
                dated("plan 1969", None, Some(-1)),
                dated("plan after", Some(101), Some(60)),
                dated("plan undated", None, None),
                dated("plan least", Some(i64::MIN), None),
                dated("plan most", Some(i64::MAX), None),
                dated("other", Some(60), None),
            ],
        );
        let spans = Spans::new(100, vec![50, 0, -50]);
        let matches = cut(&index, "plan", &spans, None, &[]);
        assert_eq!(matches.counts, [3, 1, 1, 4]);
        for hit in &matches.hits {
            let expected = match hit.entry.text() {
                "plan end" | "plan start" | "plan created" => 0,
                "plan before" => 1,
                "plan 1969" => 2,
                _ => 3,
            };
            assert_eq!(hit.span, expected, "{}", hit.entry.text());
        }
        assert_eq!(cut(&index, " ", &spans, None, &[]).counts, [4, 1, 1, 4]);
        let one = cut(&index, "plan", &Spans::default(), None, &[]);
        assert_eq!(one.counts, [9]);
        assert_eq!(paths(&one.hits), paths(&matches.hits));
    }

    #[test]
    fn all_matches_are_counted_not_only_the_hits() {
        let files = many();
        let total = files.len();
        let index = index("/r", files);
        // The dates are 0, 1 and 2.
        let spans = Spans::new(2, vec![2, 1]);
        let matches = cut(&index, "plan", &spans, None, &["/r/0/xplan 0"]);
        assert_eq!(matches.counts, [total / 3; 3]);
        assert!(total / 3 > MAX_HITS);
        let one = cut(&index, "plan", &Spans::default(), None, &[]);
        assert_eq!((one.hits.len(), one.counts), (MAX_HITS, vec![total]));

        let best = paths(&all(&index, "plan"));
        assert_eq!(paths(&cut(&index, "plan", &spans, Some(0), &[]).hits), best);
        for number in 0..3 {
            let only = cut(&index, "plan", &spans, Some(number), &[]);
            assert_eq!(only.hits.len(), MAX_HITS, "{number}");
            assert!(only.hits.iter().all(|hit| hit.span == number));
            assert!(only.hits.is_sorted_by(|a, b| order(a, b).is_le()));
            assert_eq!(only.counts, matches.counts);
        }
        for number in [3, usize::MAX] {
            let none = cut(&index, "plan", &spans, Some(number), &["/r/0/xplan 0"]);
            assert!(none.hits.is_empty());
            assert_eq!(none.counts, matches.counts);
        }
    }

    #[test]
    fn an_opened_file_is_added_only_in_its_span() {
        let mut files = many();
        files.push(file("/r/old/airplane", -9));
        let index = index("/r", files);
        let spans = Spans::new(2, vec![1, -10]);
        let opened = ["/r/old/airplane"];
        for (number, extra) in [(0, 0), (1, 1), (2, 0)] {
            let without = cut(&index, "plan", &spans, Some(number), &[]);
            let with = cut(&index, "plan", &spans, Some(number), &opened);
            assert_eq!(with.hits.len(), without.hits.len() + extra, "{number}");
            assert_eq!(with.counts, without.counts, "{number}");
        }
    }

    #[test]
    fn a_match_in_any_span_leaves_no_room_for_typos() {
        let index = index("/r", [file("/r/report", 5), file("/r/reprot", 1)]);
        let spans = Spans::new(9, vec![4, 0]);
        let exact = cut(&index, "report", &spans, Some(1), &[]);
        assert!(exact.hits.is_empty(), "the exact match is in another span");
        assert_eq!(exact.counts, [1, 0, 0]);

        let typo = cut(&index, "repart", &spans, Some(0), &[]);
        assert_eq!(paths(&typo.hits), ["/r/report"]);
        assert_eq!(typo.counts, [1, 0, 0]);
        let typo = cut(&index, "repotr", &spans, Some(1), &[]);
        assert_eq!(
            typo.counts.iter().sum::<usize>(),
            all(&index, "repotr").len()
        );
    }

    /// `count` files called "plan <number>" in `folder`, in one minute, the last one the best.
    fn mass(folder: &str, count: usize, minute: i64) -> Vec<Found> {
        let second = |n| if n + 1 == count { 59 } else { n * 58 / count };
        let time = |n| minute * 60 + second(n) as i64;
        (0..count)
            .map(|n| file(format!("{folder}/plan {n}"), time(n)))
            .collect()
    }

    fn key(folder: &str, minute: i64) -> MassKey {
        MassKey {
            folder: folder.into(),
            minute,
        }
    }

    fn asked<'a>(
        index: &'a FileIndex,
        text: &str,
        only: Option<Only>,
        opened: &[&str],
    ) -> Matches<'a> {
        let opened = opened.iter().map(PathBuf::from).collect();
        let (keep, wanted) = (|_: &Entry| true, || true);
        let spans = Spans::default();
        find(index, text, &spans, only.as_ref(), &opened, &keep, &wanted).unwrap()
    }

    /// The hits as their path and the number of files each stands for.
    fn rows(matches: &Matches) -> Vec<(String, Option<usize>)> {
        let masses = matches.hits.iter().map(|hit| hit.mass);
        paths(&matches.hits).into_iter().zip(masses).collect()
    }

    #[test]
    fn more_than_twenty_files_of_one_folder_and_minute_are_one_hit() {
        for (count, expected) in [(MAX_LOOSE, MAX_LOOSE), (MAX_LOOSE + 1, 1), (500, 1)] {
            let index = index("/r", mass("/r/a", count, 7));
            let matches = asked(&index, "plan", None, &[]);
            assert_eq!(matches.hits.len(), expected, "{count}");
            assert_eq!(matches.counts, [count], "files are counted, not hits");
            let number = (count > MAX_LOOSE).then_some(count);
            let best = (format!("/r/a/plan {}", count - 1), number);
            assert_eq!(rows(&matches)[0], best);
        }
    }

    #[test]
    fn files_of_other_folders_or_minutes_are_no_mass() {
        let two_folders = (0..40)
            .map(|n| file(format!("/r/a/{}/plan {n}", n % 2), 0))
            .collect();
        let inner = (0..40)
            .map(|n| file(format!("/r/a/{}plan {n}", ["", "in/"][n % 2]), 0))
            .collect();
        let two_minutes = (0..40)
            .map(|n| file(format!("/r/plan {n}"), 59 + n % 2))
            .collect();
        let around_zero = (0..40)
            .map(|n| file(format!("/r/plan {n}"), -(n % 2)))
            .collect();
        let undated = (0..40)
            .map(|n| Found {
                modified: None,
                ..file(format!("/r/plan {n}"), 0)
            })
            .collect();
        for (what, files) in [
            ("two folders", two_folders),
            ("a folder and one in it", inner),
            ("59 s and 60 s", two_minutes),
            ("before and after 1970", around_zero),
            ("no time", undated),
        ] {
            let files: Vec<Found> = files;
            let index = index("/r", files);
            let matches = asked(&index, "plan", None, &[]);
            assert_eq!(matches.hits.len(), 40, "{what}");
            assert!(matches.hits.iter().all(|hit| hit.mass.is_none()), "{what}");
        }
    }

    #[test]
    fn any_time_may_be_that_of_a_mass() {
        for time in [i64::MIN + 1, -61, -60, -1, 0, i64::MAX] {
            let index = index("/r", (0..21).map(|n| file(format!("/r/plan {n}"), time)));
            let matches = asked(&index, "plan", None, &[]);
            assert_eq!(rows(&matches), [("/r/plan 0".into(), Some(21))], "{time}");
            let key = MassKey::of(&matches.hits[0].entry).unwrap();
            let all = asked(&index, "plan", Some(Only::Mass(key)), &[]);
            assert_eq!(all.hits.len(), 21, "{time}");
        }
        // The later of the two dates counts.
        let created = |n: i64| Found {
            created: Some(600 + n % 60),
            ..file(format!("/r/plan {n}"), -n * 1000)
        };
        let index = index("/r", (0..30).map(created));
        assert_eq!(asked(&index, "plan", None, &[]).hits[0].mass, Some(30));
    }

    #[test]
    fn a_mass_pushes_no_other_file_out() {
        let mut files = mass("/r/clone", 500, 9);
        files.extend((0..10).map(|n| file(format!("/r/other/plan {n}"), n)));
        let index = index("/r", files);
        let matches = asked(&index, "plan", None, &[]);
        assert_eq!(matches.hits.len(), 11);
        assert_eq!(rows(&matches)[0], ("/r/clone/plan 499".into(), Some(500)));
        assert!(
            paths(&matches.hits)[1..]
                .iter()
                .all(|path| path.starts_with("/r/other"))
        );
        assert_eq!(matches.counts, [510]);
    }

    /// With enough masses of every size that each thread drops hits, and hits that differ in score.
    #[test]
    fn the_hits_are_the_best_of_all_after_the_fold() {
        let sizes = [1, 2, 19, 20, 21, 22, 60, 300];
        let mut files = Vec::new();
        for folder in 0..8 * MAX_HITS {
            let size = sizes[folder % sizes.len()];
            let name = ["plan", "xplan", "my plan"][folder % 3];
            let minute = (folder * 7 % 11) as i64;
            files.extend((0..size).map(|n| {
                let time = minute * 60 + (n * 31 % 60) as i64;
                file(format!("/r/{folder}/{name} {n}"), time)
            }));
        }
        let count = files.len();
        assert!(
            count > (MAX_THREADS - 1) * BLOCKS_PER_THREAD * BLOCK,
            "{count}"
        );
        // By folder, and so that neighbours in the list go to other blocks and threads.
        for step in [1, 7919] {
            assert!(step == 1 || !count.is_multiple_of(step));
            let files = (0..count).map(|n| files[n * step % count].clone());
            let index = index("/r", files);
            let matches = asked(&index, "plan", None, &[]);
            let expected = folded_one_by_one(&index);
            assert_eq!(rows(&matches), rows(&expected), "{step}");
            assert_eq!(matches.counts, [count]);
            assert!(matches.hits.iter().any(|hit| hit.mass.is_some()));
            assert!(matches.hits.iter().any(|hit| hit.mass.is_none()));
        }
    }

    /// What the search for "plan" is to find, from all files at once.
    fn folded_one_by_one(index: &FileIndex) -> Matches<'_> {
        let mut groups: HashMap<MassKey, Vec<Hit>> = HashMap::new();
        for entry in index.parts()[0].entries() {
            let score = score_file(&Query::new("plan"), entry.folded(), false).unwrap();
            let (span, mass) = (0, None);
            let key = MassKey::of(&entry).unwrap();
            groups.entry(key).or_default().push(Hit {
                entry,
                score,
                span,
                mass,
                part: 0,
            });
        }
        let mut expected = Vec::new();
        for mut group in groups.into_values() {
            group.sort_by(order);
            if group.len() > MAX_LOOSE {
                group[0].mass = Some(group.len());
                group.truncate(1);
            }
            expected.extend(group);
        }
        expected.sort_by(order);
        expected.truncate(MAX_HITS);
        Matches {
            hits: expected,
            counts: Vec::new(),
        }
    }

    #[test]
    fn each_mass_is_told_by_its_minute_and_its_part_of_the_index() {
        let part = |root: &str, count| {
            let mut builder = RootFilesBuilder::new(root.into(), usize::MAX);
            builder.add(mass(&format!("{root}/in"), count, 3));
            builder.add(mass(&format!("{root}/in"), 25, 5));
            Arc::new(builder.finish())
        };
        let index = FileIndex::default()
            .with_part(part("/a", 30))
            .with_part(part("/b", 40))
            .with_part(part("/c", 12));
        let matches = asked(&index, "plan", None, &[]);
        let mut masses: Vec<_> = (matches.hits.iter())
            .filter_map(|hit| Some((MassKey::of(&hit.entry)?, hit.mass?)))
            .collect();
        masses.sort_by(|(a, _), (b, _)| (&a.folder, a.minute).cmp(&(&b.folder, b.minute)));
        let expected = [
            (key("/a/in", 3), 30),
            (key("/a/in", 5), 25),
            (key("/b/in", 3), 40),
            (key("/b/in", 5), 25),
            (key("/c/in", 5), 25),
        ];
        assert_eq!(masses, expected);
        assert_eq!(matches.hits.len(), expected.len() + 12);

        for (key, count) in expected {
            let members = asked(&index, "plan", Some(Only::Mass(key.clone())), &[]);
            assert_eq!(members.hits.len(), count);
            let is_member = |hit: &Hit| MassKey::of(&hit.entry).as_ref() == Some(&key);
            assert!(members.hits.iter().all(is_member));
        }
    }

    #[test]
    fn a_file_opened_before_is_no_member_of_a_mass() {
        let index = index("/r", mass("/r/a", 22, 0));
        let opened = ["/r/a/plan 21", "/r/a/plan 3"];
        let only = || Some(Only::Mass(key("/r/a", 0)));

        let one = asked(&index, "plan", None, &opened[..1]);
        let expected = [
            ("/r/a/plan 21".into(), None),
            ("/r/a/plan 20".into(), Some(21)),
        ];
        assert_eq!(rows(&one), expected);
        assert_eq!(one.counts, [22]);
        let members = asked(&index, "plan", only(), &opened[..1]);
        assert_eq!(members.hits.len(), 21, "as many as the number says");
        assert!(!paths(&members.hits).contains(&opened[0].to_string()));

        let two = asked(&index, "plan", None, &opened);
        assert_eq!(two.hits.len(), 22, "the 20 others are no mass");
        assert!(two.hits.iter().all(|hit| hit.mass.is_none()));
    }

    #[test]
    fn the_members_of_one_mass_are_hits_of_their_own() {
        let mut files = mass("/r/a", 500, 0);
        files.extend(mass("/r/a", 30, 1));
        files.extend(mass("/r/a/in", 30, 0));
        files.push(file("/r/a/other", 0));
        let index = index("/r", files);
        let whole = asked(&index, "plan", None, &[]);
        assert_eq!(whole.hits.len(), 3);

        let members = asked(&index, "plan", Some(Only::Mass(key("/r/a", 0))), &[]);
        assert_eq!(members.hits.len(), MAX_HITS);
        assert!(members.hits.is_sorted_by(|a, b| order(a, b).is_le()));
        assert_eq!(paths(&members.hits)[0], "/r/a/plan 499");
        assert!(members.hits.iter().all(|hit| hit.mass.is_none()));
        assert_eq!(members.counts, whole.counts);

        for (folder, minute) in [
            ("/r/a", 2),
            ("/r/a", i64::MIN),
            ("/r/a/in/no", 0),
            ("/r", 0),
            ("/r/no", 0),
            ("/elsewhere", 0),
            ("", 0),
        ] {
            let none = asked(&index, "plan", Some(Only::Mass(key(folder, minute))), &[]);
            assert!(none.hits.is_empty(), "{folder} {minute}");
            assert_eq!(none.counts, whole.counts);
        }
    }

    #[test]
    fn typos_are_folded_too() {
        let index = index("/r", mass("/r/a", 30, 0));
        let matches = asked(&index, "plxn", None, &[]);
        assert_eq!(rows(&matches), [("/r/a/plan 29".into(), Some(30))]);
        let only = |minute| Some(Only::Mass(key("/r/a", minute)));
        assert_eq!(asked(&index, "plxn", only(0), &[]).hits.len(), 30);
        let none = asked(&index, "plxn", only(1), &[]);
        assert_eq!((none.hits.len(), none.counts), (0, vec![30]));
    }

    #[test]
    fn masses_of_one_span_are_folded_in_it() {
        let mut files = mass("/r/new", 30, 10);
        files.extend(mass("/r/old", 40, 1));
        files.extend(mass("/r/cut", 50, 4));
        files.push(file("/r/plan", 0));
        let index = index("/r", files);
        // The last mass has files on both sides of the cut.
        let spans = Spans::new(1000, vec![4 * 60 + 30, 0]);
        let masses = |only| {
            let matches = cut(&index, "plan", &spans, only, &[]);
            assert_eq!(matches.counts, [54, 67, 0]);
            let hits = matches.hits.iter();
            let mut masses: Vec<_> = hits.map(|hit| (hit.span, hit.mass)).collect();
            masses.sort_unstable();
            masses
        };
        let whole = [(0, Some(30)), (0, Some(50)), (1, None), (1, Some(40))];
        assert_eq!(masses(None), whole);
        assert_eq!(masses(Some(0)), [(0, Some(24)), (0, Some(30))]);
        assert_eq!(masses(Some(1)), [(1, None), (1, Some(26)), (1, Some(40))]);
        assert_eq!(masses(Some(2)), []);
    }

    #[test]
    fn a_file_not_to_keep_is_no_member() {
        let index = index("/r", mass("/r/a", 22, 0));
        for (left_out, expected) in [(1, 1), (2, 20)] {
            let keep = |entry: &Entry| (left_out..22).any(|n| entry.text() == format!("plan {n}"));
            let (spans, opened) = (Spans::default(), HashSet::new());
            let matches = find(&index, "plan", &spans, None, &opened, &keep, &|| true).unwrap();
            assert_eq!(matches.hits.len(), expected);
            assert_eq!(matches.hits[0].mass, (expected == 1).then_some(21));
        }
    }

    #[test]
    fn a_text_without_a_word_finds_every_file_the_newest_first() {
        // Each in a minute of its own, the odd ones in the later half of all times.
        let total = 2 * MAX_HITS as i64 + 20;
        let time = |n: i64| 60 * (n / 2 + if n % 2 == 1 { total } else { 0 });
        let mut files: Vec<_> = (0..total)
            .map(|n| file(format!("/r/{n}"), time(n)))
            .collect();
        files.extend(mass("/r/mass", 30, 2 * total));
        let index = index("/r", files);
        let spans = Spans::new(i64::MAX, vec![60 * total, 0]);
        let counts = [total as usize / 2 + 30, total as usize / 2, 0];

        for text in ["", " ", "/"] {
            let found = cut(&index, text, &spans, None, &["/r/0"]);
            assert_eq!(found.counts, counts);
            assert_eq!(found.hits.len(), MAX_HITS + 1);
            assert!(found.hits.iter().all(|hit| hit.score == Score::NONE));
            assert!(
                found
                    .hits
                    .is_sorted_by_key(|hit| Reverse(time_of(&hit.entry)))
            );
            let newest = ("/r/mass/plan 29".to_string(), Some(30));
            assert_eq!(rows(&found)[0], newest);
            let last = &paths(&found.hits)[MAX_HITS];
            assert_eq!(last, "/r/0", "opened before, so not cut off");
        }

        let old = cut(&index, "", &spans, Some(1), &[]);
        assert_eq!((old.hits.len(), &old.counts[..]), (MAX_HITS, &counts[..]));
        assert_eq!(paths(&old.hits)[0], format!("/r/{}", total - 2));
        assert!(old.hits.iter().all(|hit| hit.span == 1));

        let only = Some(Only::Mass(key("/r/mass", 2 * total)));
        let members = asked(&index, "", only, &[]);
        assert_eq!(members.hits.len(), 30);
        assert!(members.hits.iter().all(|hit| hit.mass.is_none()));
        assert_eq!(members.counts, [total as usize + 30]);
    }

    #[test]
    fn without_a_word_every_path_has_the_score_of_no_match() {
        let known = [Path::new("/r/a.pdf"), Path::new("/r/b/c"), Path::new("/")];
        for text in ["", "  ", "/", "~/"] {
            assert_eq!(
                score_paths(text, &known),
                [Some(Score::NONE); 3],
                "{text:?}"
            );
        }
        assert_eq!(score_paths("++", &known), [None; 3], "a word");
    }

    #[test]
    fn odd_texts_do_not_panic() {
        let index = named(&["a", "++", "🦀🦀🦀🦀🦀", "\u{200e}", " ", "c++ notes", "ж"]);
        for blank in ["", " ", "\t\n\u{a0}", "/", " // ", "~/", "\u{200e}"] {
            assert_eq!(all(&index, blank).len(), index.len(), "{blank:?}");
        }
        assert_eq!(paths(&all(&index, "++")).len(), 2);
        assert_eq!(all(&index, "🦀").len(), 1);
        let long = [
            "ё".repeat(100_000),
            "a ".repeat(50_000),
            "a/".repeat(50_000),
        ];
        for text in &long {
            let _ = all(&index, text);
        }
        for (text, expected) in [
            ("...", &[][..]),
            ("-/-", &[]),
            ("+/+", &["/r/++", "/r/c++ notes"]),
            ("🦀🦀x🦀🦀", &["/r/🦀🦀🦀🦀🦀"]),
            ("👩‍💻👩‍💻", &[]),
            ("\u{0}", &[]),
            ("\u{301}", &[]),
        ] {
            assert_eq!(paths(&all(&index, text)), expected, "{text:?}");
        }
        assert!(all(&FileIndex::default(), "a").is_empty());
        assert!(all(&self::index("/r", []), "aaaa").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_unicode_is_found_and_kept_exact() {
        use std::os::unix::ffi::OsStrExt;
        use std::path::Path;

        let path = Path::new("/r").join(OsStr::from_bytes(b"plan \xff.txt"));
        let index = index("/r", [file(path.clone(), 0)]);
        let opened = HashSet::from([path.clone()]);
        let hits = find(
            &index,
            "plan",
            &Spans::default(),
            None,
            &opened,
            &|_| true,
            &|| true,
        )
        .unwrap()
        .hits;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].entry.path(), path);
    }
}
