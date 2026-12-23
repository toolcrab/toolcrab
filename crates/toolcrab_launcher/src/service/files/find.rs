//! Finds the files whose name matches a typed text.

use std::cmp::{Ordering, Reverse};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{PathBuf, is_separator};
use std::sync::atomic::{self, AtomicUsize};
use std::thread;

use frizbee::{CaseMatching, Config, Matcher, Matching, Pattern, PatternConfig, SortStrategy};

use super::super::fold::{fold, words};
use super::super::score::{Query, Score, match_folder, may_have_typo, score_file, score_folders};
use super::{BLOCK, Block, Entry, FileIndex, ROOT, RootFiles};

/// The most files [`find`] gives.
pub const MAX_HITS: usize = 300;

/// The most threads of one search.
const MAX_THREADS: usize = 4;
/// The blocks that are worth one more thread.
const BLOCKS_PER_THREAD: usize = 8;

/// A file that matches.
#[derive(Debug, Clone, Copy)]
pub struct Hit<'a> {
    pub entry: Entry<'a>,
    /// Compares with that of an app for the same text.
    pub score: Score,
}

/// The files whose name matches `text`, at most [`MAX_HITS`], best first: by score, then the later
/// of the two dates, then name, then path. Nothing for a blank text.
///
/// Every word must stand in the name, or start a word there that is written in the other script,
/// Latin or Cyrillic. Only when no file has them all, one typo in each word of 4 letters or more
/// is forgiven, but then only in the script it is typed in. When `text` holds a `/` (on Windows
/// also a `\`), what follows the last one is searched in the name and what comes before it in the
/// names of the folders on the way to the file, from the top of the disk.
///
/// `keep` tells which files may be found at all. The files at the paths `opened` are never cut
/// off for better ones if they match. `wanted` is asked again and again, from several threads:
/// once it says no, the search stops and the answer is `None`.
pub fn find<'a>(
    index: &'a FileIndex,
    text: &str,
    opened: &HashSet<PathBuf>,
    keep: &(dyn Fn(&Entry) -> bool + Sync),
    wanted: &(dyn Fn() -> bool + Sync),
) -> Option<Vec<Hit<'a>>> {
    let (folders, name) = match text.rfind(is_separator) {
        Some(end) => (&text[..end], &text[end..]),
        None => ("", text),
    };
    // Only punctuation, as in "~/report" and "../report", names no folder.
    let folders = words(folders).next().map_or("", |_| folders);
    let mut search = Search {
        name: Query::new(name.trim_start_matches(is_separator)),
        folders: Query::new(folders),
        typos: false,
        opened,
        keep,
        wanted,
    };
    let mut query_words = search.name.words().chain(search.folders.words());
    let Some(first) = query_words.next() else {
        return Some(Vec::new());
    };
    let typos_allowed = may_have_typo(first) || query_words.any(may_have_typo);

    let hits = search.run(index)?;
    if !hits.is_empty() || !typos_allowed {
        return Some(hits);
    }
    search.typos = true;
    search.run(index)
}

struct Search<'s> {
    name: Query,
    /// Blank when the folders do not matter.
    folders: Query,
    typos: bool,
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
}

impl Search<'_> {
    fn run<'a>(&self, index: &'a FileIndex) -> Option<Vec<Hit<'a>>> {
        let mut folders = Vec::new();
        if self.folders.words().len() > 0 {
            for part in index.parts() {
                folders.push(self.score_folders_of(part)?);
            }
        }
        let opened_names: HashSet<&OsStr> = self
            .opened
            .iter()
            .filter_map(|path| path.file_name())
            .filter(|name| {
                score_file(&self.name, &fold(&name.to_string_lossy()), self.typos).is_some()
            })
            .collect();
        let pieces: Vec<Piece> = index
            .parts()
            .iter()
            .enumerate()
            .flat_map(|(place, part)| {
                part.blocks
                    .iter()
                    .enumerate()
                    .map(move |(number, block)| Piece {
                        part,
                        block,
                        first: number * BLOCK,
                        place,
                    })
            })
            .collect();

        let next = AtomicUsize::new(0);
        let work = || {
            let mut matcher = self.typos.then(|| self.matcher());
            let mut best = Best::default();
            while let Some(piece) = pieces.get(next.fetch_add(1, atomic::Ordering::Relaxed)) {
                if !(self.wanted)() {
                    return None;
                }
                let folders = folders.get(piece.place).map(Vec::as_slice);
                self.search_piece(piece, folders, &opened_names, matcher.as_mut(), &mut best);
            }
            Some(best)
        };
        let threads = thread::available_parallelism()
            .map_or(1, usize::from)
            .min(MAX_THREADS)
            .min(pieces.len().div_ceil(BLOCKS_PER_THREAD));
        let found = thread::scope(|scope| {
            // A thread that cannot start is no loss: the others take its pieces.
            let others: Vec<_> = (1..threads)
                .filter_map(|_| thread::Builder::new().spawn_scoped(scope, work).ok())
                .collect();
            let mut found = work();
            for other in others {
                let other = other
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
                found = found.zip(other).map(|(found, other)| found.merged(other));
            }
            found
        });
        found.map(Best::finish)
    }

    /// Lets through every name that can match with typos, and more; [`score_file`] decides. Without
    /// typos that alone is faster.
    fn matcher(&self) -> Matcher {
        let patterns: Vec<_> = self
            .name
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

    fn search_piece<'a>(
        &self,
        piece: &Piece<'a>,
        folders: Option<&[Option<Score>]>,
        opened_names: &HashSet<&OsStr>,
        matcher: Option<&mut Matcher>,
        best: &mut Best<'a>,
    ) {
        let block = piece.block;
        let mut check = |place: usize| {
            let in_folders = match folders {
                Some(scores) => match scores[block.rows[place].parent as usize] {
                    Some(score) => Some(score),
                    None => return,
                },
                None => None,
            };
            let Some(in_name) = score_file(&self.name, block.folded(place), self.typos) else {
                return;
            };
            let score = match in_folders {
                Some(score) if self.name.words().len() == 0 => score,
                Some(score) => score.and(in_name),
                None => in_name,
            };
            let Some(entry) = piece.part.entry(piece.first + place) else {
                return;
            };
            let hit = Hit { entry, score };
            let is_opened = !opened_names.is_empty()
                && opened_names.contains(entry.name())
                && self.opened.contains(&entry.path());
            if (is_opened || best.has_room_for(&hit)) && (self.keep)(&entry) {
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
    }

    /// How well the way to each folder of `part` matches, by folder number.
    fn score_folders_of(&self, part: &RootFiles) -> Option<Vec<Option<Score>>> {
        let words = self.folders.words().len();
        let mut best = vec![0; words * part.folders.len()];
        for name in part.root.iter() {
            let name = fold(&name.to_string_lossy());
            match_folder(&self.folders, &name, self.typos, &mut best[..words]);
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
            match_folder(&self.folders, &name, self.typos, &mut own[..words]);
        }
        Some(best.chunks(words).map(score_folders).collect())
    }
}

/// The best hits so far.
#[derive(Default)]
struct Best<'a> {
    hits: Vec<Hit<'a>>,
    /// The last of the best [`MAX_HITS`] when there were that many.
    last: Option<Hit<'a>>,
    opened: Vec<Hit<'a>>,
}

impl<'a> Best<'a> {
    fn has_room_for(&self, hit: &Hit) -> bool {
        self.last.is_none_or(|last| order(hit, &last).is_lt())
    }

    fn add(&mut self, hit: Hit<'a>, is_opened: bool) {
        if is_opened {
            self.opened.push(hit);
            return;
        }
        self.hits.push(hit);
        if self.hits.len() == 2 * MAX_HITS {
            keep_best(&mut self.hits, MAX_HITS);
            self.last = self.hits.last().copied();
        }
    }

    fn merged(mut self, other: Self) -> Self {
        self.hits.extend(other.hits);
        self.opened.extend(other.opened);
        self
    }

    fn finish(mut self) -> Vec<Hit<'a>> {
        keep_best(&mut self.opened, MAX_HITS);
        keep_best(&mut self.hits, MAX_HITS - self.opened.len());
        self.hits.extend(self.opened);
        self.hits.sort_unstable_by(order);
        self.hits
    }
}

fn keep_best(hits: &mut Vec<Hit>, count: usize) {
    hits.sort_unstable_by(order);
    hits.truncate(count);
}

/// The better hit first. Two files are never equal, so the order does not hang on that of the
/// walk.
fn order(a: &Hit, b: &Hit) -> Ordering {
    let cheap = |hit: &Hit| {
        let row = hit.entry.row;
        Reverse((hit.score, row.modified.max(row.created)))
    };
    cheap(a)
        .cmp(&cheap(b))
        .then_with(|| a.entry.folded().cmp(b.entry.folded()))
        .then_with(|| a.entry.path().cmp(&b.entry.path()))
}

#[cfg(test)]
mod tests {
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
        find(index, text, &HashSet::new(), &|_| true, &|| true).unwrap()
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

    /// Enough files for several blocks and threads, most of them alike.
    fn many() -> Vec<Found> {
        (0..12 * BLOCK as i64)
            .map(|n| file(format!("/r/{}/xplan {}", n % 9, n % 50), n % 3))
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
            paths(&find(&index, "plan", &opened, &|_| true, &|| true).unwrap())
        };
        let best = find(&[]);
        assert!(!best.iter().any(|path| path.ends_with("airplane")));

        let hits = find(&["/r/old/airplane", "/r/old/other", "/gone/airplane"]);
        assert_eq!(hits.len(), MAX_HITS);
        assert_eq!(hits[..MAX_HITS - 1], best[..MAX_HITS - 1]);
        assert_eq!(hits[MAX_HITS - 1], "/r/old/airplane");
        assert_eq!(find(&[&best[0]]), best, "one of the best is not doubled");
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
        let hits = find(&index, "plan", &HashSet::new(), &keep, &|| true).unwrap();
        assert!(hits.len() == MAX_HITS && hits.iter().all(|hit| keep(&hit.entry)));
        let none = find(&index, "plan", &HashSet::new(), &|_| false, &|| true);
        assert!(none.unwrap().is_empty());
    }

    #[test]
    fn a_search_that_is_no_longer_wanted_stops() {
        let index = index("/r", many());
        let pieces = index.len().div_ceil(BLOCK);
        for (text, asked_in_all) in [("plan", pieces), ("plxn", 2 * pieces)] {
            for limit in [0, 1, 5, asked_in_all - 1, asked_in_all] {
                let asked = AtomicUsize::new(0);
                let wanted = || asked.fetch_add(1, atomic::Ordering::Relaxed) < limit;
                let hits = find(&index, text, &HashSet::new(), &|_| true, &wanted);
                assert_eq!(hits.is_some(), limit == asked_in_all, "{text} {limit}");
                let asked = asked.into_inner();
                assert!(asked <= limit + MAX_THREADS, "{text} {limit}: {asked}");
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
    fn odd_texts_do_not_panic() {
        let index = named(&["a", "++", "🦀🦀🦀🦀🦀", "\u{200e}", " ", "c++ notes", "ж"]);
        for blank in ["", " ", "\t\n\u{a0}", "/", " // ", "\u{200e}"] {
            assert!(all(&index, blank).is_empty(), "{blank:?}");
        }
        assert_eq!(paths(&all(&index, "++")).len(), 2);
        assert_eq!(all(&index, "🦀").len(), 1);
        let long = [
            "ё".repeat(100_000),
            "a ".repeat(50_000),
            "a/".repeat(50_000),
        ];
        let odd = ["...", "🦀🦀x🦀🦀", "👩‍💻👩‍💻", "\u{0}", "\u{301}", "~/", "-/-"];
        for text in long.iter().map(String::as_str).chain(odd) {
            let _ = all(&index, text);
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
        let hits = find(&index, "plan", &opened, &|_| true, &|| true).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].entry.path(), path);
    }
}
