use std::ops::RangeInclusive;
use std::time::{Duration, UNIX_EPOCH};

use toolcrab_core::testing::{TempDir, capture_logs, logged};

use super::super::roots::FolderState;
use super::super::service::tests::{FakeDisk, slow_files};
use super::super::{Found, RootFilesBuilder};
use super::*;
use crate::service::launcher::tests::{FakeSystem, START, wait_for};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    /// `find` asks whether the search is still wanted.
    Searching,
    /// `find` came to its end; nothing is published yet.
    Found,
    /// The thread is done with the request.
    Ended,
    /// As the three above, for the files to go on with. Their generations are counted apart.
    Picking,
    Picked,
    PickEnded,
}

/// Tells how far the searches came, and holds one of them there.
#[derive(Default)]
pub(super) struct Probe {
    state: Mutex<Reached>,
    changed: Condvar,
}

#[derive(Default)]
struct Reached {
    stages: Vec<(Stage, u64)>,
    /// A search of these generations that comes to this stage goes on only when this changes.
    held: Option<(Stage, RangeInclusive<u64>)>,
}

impl Probe {
    pub(super) fn reach(&self, stage: Stage, generation: u64) {
        let mut state = lock(&self.state);
        state.stages.push((stage, generation));
        let held = |state: &mut Reached| {
            (state.held.as_ref())
                .is_some_and(|(at, generations)| *at == stage && generations.contains(&generation))
        };
        drop(self.changed.wait_while(state, held).unwrap());
    }

    fn hold(&self, stage: Stage, generation: u64) {
        lock(&self.state).held = Some((stage, generation..=generation));
    }

    fn hold_from(&self, stage: Stage, generation: u64) {
        lock(&self.state).held = Some((stage, generation..=u64::MAX));
    }

    fn release(&self) {
        lock(&self.state).held = None;
        self.changed.notify_all();
    }

    fn has_reached(&self, stage: Stage, generation: u64) -> bool {
        lock(&self.state).stages.contains(&(stage, generation))
    }

    #[track_caller]
    fn wait(&self, stage: Stage, generation: u64) {
        wait_for("the search comes there", || {
            self.has_reached(stage, generation)
        });
    }

    fn searches(&self) -> Vec<u64> {
        let state = lock(&self.state);
        let ended = state.stages.iter().filter(|(at, _)| *at == Stage::Ended);
        ended.map(|(_, generation)| *generation).collect()
    }
}

/// Lets no answer to the request `generation` or a later one be published until [`release`]. A later
/// one may take the place of `generation` before its search starts.
pub(crate) fn hold_answers_from(search: &FileSearch, generation: u64) {
    search.probe.hold_from(Stage::Found, generation);
}

/// Lets the pick for the request `generation` go no further than its start until [`release`].
pub(crate) fn hold_pick(search: &FileSearch, generation: u64) {
    search.probe.hold(Stage::Picking, generation);
}

/// Waits until that pick stands there.
#[track_caller]
pub(crate) fn wait_pick(search: &FileSearch, generation: u64) {
    search.probe.wait(Stage::Picking, generation);
}

pub(crate) fn release(search: &FileSearch) {
    search.probe.release();
}

/// The date of the files of a [`Rig`].
const DATE: u64 = 2_000_000_000;

struct Rig {
    search: Arc<FileSearch>,
    launcher: Arc<Launcher>,
    system: FakeSystem,
    files: Arc<Files>,
    disk: FakeDisk,
    /// What was there at each call of the callback.
    published: Arc<Mutex<Vec<Arc<FileResults>>>>,
    /// As `published`, of the files to go on with.
    published_recent: Arc<Mutex<Vec<Arc<RecentFiles>>>>,
    dir: TempDir,
}

impl Rig {
    /// With empty files at `paths`, all of one date; the folders `chosen` are read.
    fn new(name: &str, chosen: &[&str], paths: &[&str]) -> Self {
        let (system, disk) = (FakeSystem::new(&[]), FakeDisk::default());
        let launcher = Arc::new(Launcher::new(Box::new(system.clone())));
        let files = Arc::new(slow_files(disk.clone()));
        let rig = Self {
            search: Arc::new(FileSearch::new(launcher.clone(), files.clone())),
            launcher,
            system,
            files,
            disk,
            published: Arc::default(),
            published_recent: Arc::default(),
            dir: TempDir::new(name),
        };
        for path in paths {
            rig.add(path);
        }
        rig.launcher
            .start(rig.dir.join("state/usage.json"))
            .unwrap();
        wait_for("the first scan", || !rig.launcher.snapshot().loading);
        rig.files.start();
        let chosen = chosen.iter().map(|folder| rig.dir.join(folder));
        rig.files.set_folders(true, chosen.collect());
        rig.wait_read();
        let (search, published) = (Arc::downgrade(&rig.search), rig.published.clone());
        let published_recent = rig.published_recent.clone();
        rig.search.on_change(move || {
            let search = search.upgrade().unwrap();
            lock(&published).push(search.results());
            lock(&published_recent).push(search.recent());
        });
        rig.search.start();
        rig
    }

    /// Modified at [`DATE`], created on the real day of the run, which cannot be set. A search
    /// takes the later date. The files to go on with take none after the clock: at [`START`] only
    /// the day of the run may count, so a test that asks for them uses [`Rig::lately`].
    fn add(&self, path: &str) {
        self.add_dated(path, DATE);
    }

    fn add_dated(&self, path: &str, date: u64) {
        let full = self.dir.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        let file = std::fs::File::create(full).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(date))
            .unwrap();
    }

    /// As [`Rig::ask`], with rows for the files of one span only if `only` names it.
    #[track_caller]
    fn ask_cut(&self, text: &str, spans: &Spans, only: Option<usize>) -> Arc<FileResults> {
        let only = only.map(Only::Span);
        let generation = self.search.ask(text, spans, only.clone());
        self.search.probe.wait(Stage::Ended, generation);
        let results = self.search.results();
        assert_eq!(
            (results.generation, &results.spans, &results.only),
            (generation, spans, &only)
        );
        results
    }

    /// As [`Rig::ask`], for the files of `kind`.
    #[track_caller]
    fn ask_kind(
        &self,
        text: &str,
        spans: &Spans,
        only: Option<Only>,
        kind: Option<FileKind>,
    ) -> Arc<FileResults> {
        self.ask_between(text, spans, only, kind, None)
    }

    /// As [`Rig::ask_kind`], for the files with their time in `between`.
    #[track_caller]
    fn ask_between(
        &self,
        text: &str,
        spans: &Spans,
        only: Option<Only>,
        kind: Option<FileKind>,
        between: Option<Between>,
    ) -> Arc<FileResults> {
        let search = &self.search;
        let generation = search.ask_kind(text, spans, only.clone(), kind, between);
        self.search.probe.wait(Stage::Ended, generation);
        let results = self.search.results();
        assert_eq!((results.generation, &*results.text), (generation, text));
        assert_eq!((&results.only, results.kind), (&only, kind));
        assert_eq!(results.between, between);
        results
    }

    #[track_caller]
    fn wait_read(&self) {
        wait_for("the folders are read", || {
            let folders = self.files.folders();
            folders
                .iter()
                .all(|folder| folder.state == FolderState::Ready)
        });
    }

    #[track_caller]
    fn read_again(&self) {
        self.files.refresh_now();
        self.wait_read();
    }

    /// Asks and waits until the search is over.
    #[track_caller]
    fn ask(&self, text: &str) -> Arc<FileResults> {
        let generation = self.search.ask(text, &Spans::default(), None);
        self.search.probe.wait(Stage::Ended, generation);
        let results = self.search.results();
        assert_eq!((results.generation, &*results.text), (generation, text));
        results
    }

    /// Asks and waits until the search stands still at `stage`.
    #[track_caller]
    fn ask_held(&self, stage: Stage, text: &str) -> u64 {
        let next = self.search.newest.load(Ordering::Relaxed) + 1;
        self.search.probe.hold(stage, next);
        assert_eq!(self.search.ask(text, &Spans::default(), None), next);
        self.search.probe.wait(stage, next);
        next
    }

    fn open(&self, path: &str) {
        let path = self.dir.join(path);
        let key = file_key(&path).unwrap();
        let count = || {
            self.launcher
                .snapshot()
                .usage
                .get(&key)
                .map(|used| used.count)
        };
        let before = count();
        futures::executor::block_on(self.launcher.open_file(&path))
            .unwrap()
            .unwrap();
        wait_for("the count", || count() != before);
    }

    /// The generations published since the last call.
    fn take_published(&self) -> Vec<u64> {
        let published = std::mem::take(&mut *lock(&self.published));
        published.iter().map(|results| results.generation).collect()
    }

    /// As [`Rig::new`], a minute after the date of the files.
    fn lately(name: &str, chosen: &[&str], paths: &[&str]) -> Self {
        let rig = Self::new(name, chosen, paths);
        rig.system.set(|world| world.clock = DATE - START + 60);
        rig
    }

    /// Asks for the files to go on with and waits until the pass is over.
    #[track_caller]
    fn ask_recent(&self) -> Arc<RecentFiles> {
        let generation = self.search.ask_recent();
        self.search.probe.wait(Stage::PickEnded, generation);
        let recent = self.search.recent();
        assert_eq!(recent.generation, generation);
        recent
    }

    /// Asks for the files to go on with and waits until the pass stands still at `stage`.
    #[track_caller]
    fn ask_recent_held(&self, stage: Stage) -> u64 {
        let next = lock(&self.search.inner).newest_recent + 1;
        self.search.probe.hold(stage, next);
        assert_eq!(self.search.ask_recent(), next);
        self.search.probe.wait(stage, next);
        next
    }

    /// The generations of the files to go on with at each call of the callback since the last time.
    fn take_published_recent(&self) -> Vec<u64> {
        let published = std::mem::take(&mut *lock(&self.published_recent));
        published.iter().map(|recent| recent.generation).collect()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.search.stop();
        self.search.probe.release();
        self.files.stop();
        self.disk.set(|world| world.stuck_walks.clear());
        self.launcher.stop();
    }
}

fn names(results: &FileResults) -> Vec<&str> {
    results.rows.iter().map(|row| row.name.as_str()).collect()
}

fn recent_names(recent: &RecentFiles) -> Vec<&str> {
    let files = recent.files.iter();
    files.map(|file| file.row.name.as_str()).collect()
}

#[test]
fn a_newer_request_stops_the_search_that_runs() {
    let rig = Rig::new("search-newer", &["a"], &["a/one", "a/two"]);
    let first = rig.ask_held(Stage::Searching, "one");
    let second = rig.search.ask("two", &Spans::default(), None);
    assert!(rig.take_published().is_empty(), "the ask did not wait");
    rig.search.probe.release();
    rig.search.probe.wait(Stage::Ended, second);
    assert!(
        !rig.search.probe.has_reached(Stage::Found, first),
        "stopped"
    );
    assert_eq!(rig.take_published(), [second]);
    assert_eq!(names(&rig.search.results()), ["two"]);
}

#[test]
fn a_newer_request_takes_the_place_of_one_that_waits() {
    let rig = Rig::new("search-waiting", &["a"], &["a/one", "a/two"]);
    let first = rig.ask_held(Stage::Searching, "one");
    let waits = [
        rig.search.ask("o", &Spans::default(), None),
        rig.search.ask("on", &Spans::default(), None),
    ];
    let last = rig.search.ask("two", &Spans::default(), None);
    rig.search.probe.release();
    rig.search.probe.wait(Stage::Ended, last);
    assert_eq!(rig.search.probe.searches(), [first, last]);
    assert!(waits.iter().all(|waited| (first..last).contains(waited)));
    assert_eq!(rig.take_published(), [last]);
}

#[test]
fn a_result_that_is_not_the_newest_is_dropped() {
    let rig = Rig::new("search-late", &["a"], &["a/one", "a/two"]);
    let first = rig.ask_held(Stage::Found, "one");
    let second = rig.search.ask("two", &Spans::default(), None);
    rig.search.probe.release();
    rig.search.probe.wait(Stage::Ended, second);
    assert!(rig.search.probe.has_reached(Stage::Ended, first));
    assert_eq!(rig.take_published(), [second]);
}

#[test]
fn generations_only_grow() {
    let rig = Rig::new("search-generations", &["a"], &["a/one"]);
    let mut last = 0;
    let mut check = |generation: u64| {
        assert!(generation > last, "{generation} after {last}");
        last = generation;
    };
    for text in ["one", "", "one", "none"] {
        check(rig.search.ask(text, &Spans::default(), None));
    }
    rig.search.stop();
    check(rig.search.results().generation);
    check(rig.search.ask("one", &Spans::default(), None));
    check(rig.search.ask("", &Spans::default(), None));
    rig.search.start();
    check(rig.ask("one").generation);
}

#[test]
fn each_request_is_published_once_as_a_whole() {
    let rig = Rig::new("search-once", &["a", "b"], &["a/one", "b/one more"]);
    let results = rig.ask("one");
    assert_eq!(names(&results), ["one", "one more"]);
    let none = rig.ask("nothing");
    assert!(none.rows.is_empty());
    assert_eq!(rig.take_published(), [results.generation, none.generation]);
}

#[test]
fn a_search_takes_the_index_and_the_uses_of_its_start() {
    let rig = Rig::new("search-input", &["a"], &["a/note 1", "a/note 2"]);
    rig.ask_held(Stage::Searching, "note");
    let second = rig.search.ask("note", &Spans::default(), None);
    rig.add("a/note 3");
    rig.read_again();
    rig.open("a/note 2");
    rig.search.probe.release();
    rig.search.probe.wait(Stage::Ended, second);
    let results = rig.search.results();
    assert_eq!(names(&results), ["note 2", "note 1", "note 3"]);
    let uses = results
        .rows
        .iter()
        .map(|row| row.used.map(|used| used.count));
    assert!(uses.eq([Some(1), None, None]));
}

#[test]
fn a_search_does_not_wait_for_a_walk() {
    let rig = Rig::new("search-walk", &["a"], &["a/one"]);
    rig.disk.set(|world| world.stuck_walks = vec!["a"]);
    rig.files.refresh_now();
    wait_for("the walk", || {
        rig.disk.get(|world| !world.standing.is_empty())
    });
    assert_eq!(names(&rig.ask("one")), ["one"]);
}

#[test]
fn a_row_holds_all_that_the_index_knows() {
    let found = |path: &str| Found {
        path: path.into(),
        modified: Some(5),
        created: Some(-5),
        size: 7,
        kind: FileKind::of_file(Path::new(path)),
        is_package: false,
        cloud_only: false,
    };
    let mut builder = RootFilesBuilder::new("/r".into(), 9);
    builder.add([
        Found {
            cloud_only: true,
            ..found("/r/in/x Счёт.pdf")
        },
        Found {
            kind: FileKind::Folder,
            modified: None,
            ..found("/r/x folder")
        },
        Found {
            is_package: true,
            ..found("/r/x.rtfd")
        },
    ]);
    let index = FileIndex::default().with_part(Arc::new(builder.finish()));
    let hits = find(
        &index,
        "x",
        &Spans::default(),
        None,
        &HashSet::new(),
        &|_| true,
        &|| true,
    )
    .unwrap()
    .hits;
    let use_ = Used {
        count: 2,
        last_used: 9,
    };
    let used = HashMap::from([(Path::new("/r/in/x Счёт.pdf"), use_)]);
    let row = |name: &str| {
        let hit = hits.iter().find(|hit| hit.entry.text() == name).unwrap();
        (FileRow::new(hit, &used), hit.score)
    };

    let (file, score) = row("x Счёт.pdf");
    let expected = FileRow {
        path: "/r/in/x Счёт.pdf".into(),
        name: "x Счёт.pdf".into(),
        folder: Path::new("/r").join("in").to_str().unwrap().into(),
        kind: FileKind::Pdf,
        is_folder: false,
        is_package: false,
        is_cloud_only: true,
        modified: Some(5),
        created: Some(-5),
        time: Some(5),
        span: 0,
        size: Some(7),
        score,
        used: Some(use_),
        mass: None,
    };
    assert_eq!(file, expected);
    let (folder, _) = row("x folder");
    assert!(folder.is_folder && !folder.is_package && !folder.is_cloud_only);
    assert_eq!(
        (folder.modified, folder.size, folder.used),
        (None, None, None)
    );
    let (package, _) = row("x.rtfd");
    assert!(package.is_package && !package.is_folder);
}

#[test]
fn uses_order_only_files_of_equal_score() {
    let paths = ["a/my note", "a/note 1", "a/note 2", "a/note 3", "a/note 4"];
    let rig = Rig::new("search-order", &["a"], &paths);
    let unused = ["note 1", "note 2", "note 3", "note 4", "my note"];
    assert_eq!(names(&rig.ask("note")), unused);
    for path in ["a/my note", "a/my note", "a/note 4", "a/note 3", "a/note 4"] {
        rig.open(path);
    }
    let used = ["note 4", "note 3", "note 1", "note 2", "my note"];
    assert_eq!(names(&rig.ask("note")), used);

    rig.system.set(|world| world.clock = 90 * 24 * 60 * 60);
    rig.open("a/note 2");
    let later = ["note 2", "note 4", "note 3", "note 1", "my note"];
    assert_eq!(names(&rig.ask("note")), later);
}

#[test]
fn a_blank_text_alone_finds_every_file_the_newest_first() {
    let (rig, spans) = dated("search-blank");
    rig.take_published();
    for blank in ["", " \t\n"] {
        let results = rig.ask_cut(blank, &spans, None);
        assert_eq!(names(&results), ["one 3", "one 1", "one 2"]);
        assert_eq!((&*results.text, &*results.counts), (blank, &[1, 2, 0][..]));
        assert!(results.rows.iter().all(|row| row.score == Score::NONE));
        assert_eq!(rig.take_published(), [results.generation]);
    }
}

#[test]
fn a_new_index_or_use_starts_no_search() {
    let rig = Rig::new("search-index", &["a"], &["a/one"]);
    let before = rig.ask("one");
    rig.take_published();
    rig.add("a/one more");
    rig.read_again();
    rig.open("a/one");
    assert_eq!(rig.files.index().len(), 2);
    assert!(Arc::ptr_eq(&rig.search.results(), &before));
    let next = rig.ask("one");
    assert_eq!(names(&next), ["one", "one more"]);
    assert_eq!(
        rig.search.probe.searches(),
        [before.generation, next.generation]
    );
    assert_eq!(rig.take_published(), [next.generation]);
}

#[test]
fn a_forgotten_file_stays_out_until_its_folder_is_read_again() {
    let rig = Rig::new(
        "search-forget",
        &["a", "b"],
        &["a/one 1", "a/one 2", "b/one 3"],
    );
    let before = rig.ask("one");
    rig.take_published();
    let path = rig.dir.join("a/one 1");
    rig.search.forget(&path);
    let after = rig.search.results();
    assert_eq!(names(&after), ["one 2", "one 3"]);
    assert_eq!(
        (after.generation, &after.text),
        (before.generation, &before.text)
    );
    assert_eq!(before.rows.len(), 3, "a published answer never changes");
    assert_eq!(rig.take_published(), [after.generation]);
    rig.search.forget(&path);
    rig.search.forget(&rig.dir.join("none"));
    assert!(rig.take_published().is_empty(), "nothing changed");

    for text in ["one", "one 1", "on"] {
        assert!(!names(&rig.ask(text)).contains(&"one 1"), "{text}");
    }
    let part = rig.files.index().part(&rig.dir.join("a")).unwrap().clone();
    rig.files.set_folders(true, vec![rig.dir.join("a")]);
    rig.files
        .set_folders(true, vec![rig.dir.join("a"), rig.dir.join("b")]);
    rig.wait_read();
    let index = rig.files.index();
    assert!(Arc::ptr_eq(index.part(&rig.dir.join("a")).unwrap(), &part));
    assert_eq!(names(&rig.ask("one")), ["one 2", "one 3"]);

    rig.read_again();
    assert_eq!(names(&rig.ask("one")), ["one 1", "one 2", "one 3"]);
    assert!(lock(&rig.search.inner).gone.is_empty());
}

#[test]
fn a_file_forgotten_during_a_search_is_not_in_its_answer() {
    let rig = Rig::new("search-forget-late", &["a"], &["a/one 1", "a/one 2"]);
    for stage in [Stage::Searching, Stage::Found] {
        rig.read_again();
        assert_eq!(rig.ask("one").rows.len(), 2);
        let generation = rig.ask_held(stage, "one");
        rig.search.forget(&rig.dir.join("a/one 1"));
        rig.search.probe.release();
        rig.search.probe.wait(Stage::Ended, generation);
        let results = rig.search.results();
        assert_eq!(results.generation, generation);
        assert_eq!(names(&results), ["one 2"], "{stage:?}");
    }
}

#[test]
fn a_forgotten_file_does_not_hide_that_only_a_typo_is_left() {
    let rig = Rig::new("search-forget-typo", &["a"], &["a/kitten", "a/kittan"]);
    assert_eq!(names(&rig.ask("kitten")), ["kitten"]);
    rig.search.forget(&rig.dir.join("a/kitten"));
    assert_eq!(names(&rig.ask("kitten")), ["kittan"]);
}

#[test]
fn a_forgotten_file_belongs_to_the_innermost_folder_read_by_itself() {
    let rig = Rig::new(
        "search-forget-inner",
        &["a", "a/.in"],
        &["a/one 1", "a/.in/one 2"],
    );
    assert_eq!(rig.files.index().parts().len(), 2);
    rig.search.forget(&rig.dir.join("a/.in/one 2"));
    rig.search.forget(&rig.dir.join("a/one 1"));
    assert!(rig.ask("one").rows.is_empty());
    let inner = lock(&rig.search.inner);
    let root = |path: &str| {
        let part = inner.gone[&rig.dir.join(path)].upgrade().unwrap();
        part.root().to_path_buf()
    };
    assert_eq!(root("a/.in/one 2"), rig.dir.join("a/.in"));
    assert_eq!(root("a/one 1"), rig.dir.join("a"));
}

/// A rig with "one 1" and "one 2" at its date and "one 3" ten seconds later, and spans that hold
/// "one 3", the other two, and nothing.
fn dated(name: &str) -> (Rig, Spans) {
    let rig = Rig::new(name, &["a"], &["a/one 1", "a/one 2"]);
    rig.add_dated("a/one 3", DATE + 10);
    rig.read_again();
    let date = DATE as i64;
    (rig, Spans::new(date + 10, vec![date + 1, date]))
}

#[test]
fn an_answer_counts_all_and_gives_the_rows_asked_for() {
    let (rig, spans) = dated("search-spans");
    let all = rig.ask_cut("one", &spans, None);
    assert_eq!(names(&all), ["one 3", "one 1", "one 2"]);
    assert_eq!(all.counts, [1, 2, 0]);
    let date = DATE as i64;
    let places: Vec<_> = all.rows.iter().map(|row| (row.time, row.span)).collect();
    let (new, old) = ((Some(date + 10), 0), (Some(date), 1));
    assert_eq!(places, [new, old, old]);
    for (only, rows) in [(0, &["one 3"][..]), (1, &["one 1", "one 2"]), (7, &[])] {
        let results = rig.ask_cut("one", &spans, Some(only));
        assert_eq!(names(&results), rows, "{only}");
        assert_eq!(results.counts, all.counts, "{only}");
    }
    assert_eq!(rig.ask("one").counts, [3]);
    assert_eq!(rig.ask_cut("", &spans, None).counts, all.counts);
}

#[test]
fn a_forgotten_file_is_not_counted() {
    let (rig, spans) = dated("search-forget-count");
    rig.ask_cut("one", &spans, None);
    rig.search.forget(&rig.dir.join("a/one 1"));
    assert_eq!(rig.search.results().counts, [1, 1, 0], "in the old answer");
    assert_eq!(rig.ask_cut("one", &spans, None).counts, [1, 1, 0]);
    assert_eq!(rig.ask_cut("one", &spans, Some(0)).counts, [1, 1, 0]);

    let generation = rig.ask_held(Stage::Found, "one");
    rig.search.forget(&rig.dir.join("a/one 2"));
    rig.search.probe.release();
    rig.search.probe.wait(Stage::Ended, generation);
    assert_eq!(rig.search.results().counts, [1], "forgotten meanwhile");
}

#[test]
fn of_requests_for_one_text_the_newest_wins() {
    let (rig, first) = dated("search-newest-cut");
    let other = Spans::new(DATE as i64, vec![DATE as i64]);
    for (spans, only, rows, counts) in [
        (&first, Some(0), &["one 3"][..], &[1, 2, 0][..]),
        (&other, None, &["one 3", "one 1", "one 2"], &[2, 1]),
    ] {
        for stage in [Stage::Searching, Stage::Found] {
            let next = rig.search.newest.load(Ordering::Relaxed) + 1;
            rig.search.probe.hold(stage, next);
            rig.search.ask("one", &first, None);
            rig.search.probe.wait(stage, next);
            rig.take_published();
            let last = rig.search.ask("one", spans, only.map(Only::Span));
            rig.search.probe.release();
            rig.search.probe.wait(Stage::Ended, last);
            assert_eq!(rig.take_published(), [last]);
            let results = rig.search.results();
            assert_eq!((names(&results), &*results.counts), (rows.to_vec(), counts));
        }
    }
}

/// A rig with "note 1.pdf" and "note 2.txt" at its date and "note 3.pdf" ten seconds later, and
/// spans that hold the last, the other two, and nothing.
fn of_two_kinds(name: &str) -> (Rig, Spans) {
    let rig = Rig::new(name, &["a"], &["a/note 1.pdf", "a/note 2.txt"]);
    rig.add_dated("a/note 3.pdf", DATE + 10);
    rig.read_again();
    let date = DATE as i64;
    (rig, Spans::new(date + 10, vec![date + 1, date]))
}

const PDF: Option<FileKind> = Some(FileKind::Pdf);

#[test]
fn only_files_of_the_kind_asked_for_are_found_and_counted() {
    let (rig, spans) = of_two_kinds("search-kind");
    for text in ["note", ""] {
        let pdf = rig.ask_kind(text, &spans, None, PDF);
        assert_eq!(names(&pdf), ["note 3.pdf", "note 1.pdf"], "{text:?}");
        assert_eq!(pdf.counts, [1, 1, 0]);
        let old = rig.ask_kind(text, &spans, Some(Only::Span(1)), PDF);
        assert_eq!(names(&old), ["note 1.pdf"], "{text:?}");
        assert_eq!(old.counts, [1, 1, 0]);
        let none = rig.ask_kind(text, &spans, None, Some(FileKind::Image));
        assert!(none.rows.is_empty());
        assert_eq!(none.counts, [0; 3]);
    }
    let every = rig.ask_kind("note", &spans, None, None);
    assert_eq!(names(&every), ["note 3.pdf", "note 1.pdf", "note 2.txt"]);
    assert_eq!(every.counts, [1, 2, 0]);

    rig.search.forget(&rig.dir.join("a/note 3.pdf"));
    let left = rig.ask_kind("", &spans, None, PDF);
    assert_eq!(
        (names(&left), &*left.counts),
        (vec!["note 1.pdf"], &[0, 1, 0][..])
    );
}

#[test]
fn a_typo_is_forgiven_when_no_file_of_the_kind_matches_without() {
    let rig = Rig::new(
        "search-kind-typo",
        &["a"],
        &["a/reprot.txt", "a/report.pdf"],
    );
    let spans = Spans::default();
    let pdf = rig.ask_kind("reprot", &spans, None, PDF);
    assert_eq!((names(&pdf), &*pdf.counts), (vec!["report.pdf"], &[1][..]));
    let every = rig.ask_kind("reprot", &spans, None, None);
    assert_eq!(names(&every), ["reprot.txt"]);
}

#[test]
fn a_mass_has_only_files_of_the_kind_asked_for() {
    let rig = Rig::new("search-kind-mass", &["a"], &["a/note 0.pdf"]);
    for number in 0..22 {
        let second = DATE / 60 * 60 + number;
        rig.add_dated(&format!("a/note {number}.pdf"), second);
        rig.add_dated(&format!("a/note {number}.txt"), second);
    }
    rig.read_again();
    let spans = Spans::default();
    for text in ["note", ""] {
        let pdf = rig.ask_kind(text, &spans, None, PDF);
        assert_eq!(masses(&pdf), [("note 21.pdf", Some(22))], "{text:?}");
        assert_eq!(pdf.counts, [22]);
        let only = Only::Mass(pdf.rows[0].mass.as_ref().unwrap().key.clone());
        let members = rig.ask_kind(text, &spans, Some(only.clone()), PDF);
        assert_eq!((members.rows.len(), &*members.counts), (22, &[22][..]));
        assert!(members.rows.iter().all(|row| row.kind == FileKind::Pdf));
        let every = rig.ask_kind(text, &spans, Some(only), None);
        assert_eq!((every.rows.len(), &*every.counts), (44, &[44][..]));
    }
}

/// The stretch of time from `first` to `last` seconds after [`DATE`].
fn after_date(first: i64, last: i64) -> Option<Between> {
    let date = DATE as i64;
    Some(Between {
        first: date + first,
        last: date + last,
    })
}

#[test]
fn only_files_of_the_time_asked_for_are_found_and_counted() {
    let rig = Rig::new("search-between", &["a"], &["a/note 0.pdf"]);
    for (name, second) in [("1.txt", 1), ("2.pdf", 2), ("3.pdf", 3), ("4.txt", 4)] {
        rig.add_dated(&format!("a/note {name}"), DATE + second);
    }
    rig.read_again();
    let date = DATE as i64;
    let spans = Spans::new(date + 10, vec![date + 3, date]);
    let middle = after_date(1, 3);
    for text in ["note", ""] {
        let found = rig.ask_between(text, &spans, None, None, middle);
        let expected = ["note 3.pdf", "note 2.pdf", "note 1.txt"];
        assert_eq!(names(&found), expected, "{text:?}");
        assert_eq!(found.counts, [1, 2, 0]);
        let old = rig.ask_between(text, &spans, Some(Only::Span(1)), None, middle);
        assert_eq!(names(&old), ["note 2.pdf", "note 1.txt"], "{text:?}");
        assert_eq!(old.counts, [1, 2, 0]);
        let pdf = rig.ask_between(text, &spans, None, PDF, middle);
        assert_eq!(names(&pdf), ["note 3.pdf", "note 2.pdf"], "{text:?}");
        assert_eq!(pdf.counts, [1, 1, 0]);
        let none = rig.ask_between(text, &spans, None, None, after_date(5, 9));
        assert!(none.rows.is_empty());
        assert_eq!(none.counts, [0; 3]);
        let every = rig.ask_between(text, &spans, None, None, None);
        assert_eq!((every.rows.len(), &*every.counts), (5, &[2, 3, 0][..]));
    }

    rig.search.forget(&rig.dir.join("a/note 2.pdf"));
    let left = rig.ask_between("note", &spans, None, None, middle);
    assert_eq!(names(&left), ["note 3.pdf", "note 1.txt"]);
    assert_eq!(left.counts, [1, 1, 0]);
}

#[test]
fn a_typo_is_forgiven_when_no_file_of_the_time_matches_without() {
    let rig = Rig::new("search-between-typo", &["a"], &["a/reprot.pdf"]);
    rig.add_dated("a/report.pdf", DATE + 10);
    rig.read_again();
    let spans = Spans::default();
    let late = rig.ask_between("reprot", &spans, None, None, after_date(1, 10));
    assert_eq!(
        (names(&late), &*late.counts),
        (vec!["report.pdf"], &[1][..])
    );
    let every = rig.ask_between("reprot", &spans, None, None, after_date(0, 10));
    assert_eq!(names(&every), ["reprot.pdf"]);
}

#[test]
fn a_mass_has_only_files_of_the_time_asked_for() {
    let minute = DATE / 60 * 60;
    let rig = Rig::new("search-between-mass", &["a"], &["a/note 0"]);
    for number in 0..30 {
        rig.add_dated(&format!("a/note {number}"), minute + number);
    }
    rig.read_again();
    let spans = Spans::default();
    let first = minute as i64 + 3;
    let between = |last| Some(Between { first, last });
    for text in ["note", ""] {
        let found = rig.ask_between(text, &spans, None, None, between(first + 21));
        assert_eq!(masses(&found), [("note 24", Some(22))], "{text:?}");
        assert_eq!(found.counts, [22]);
        let only = Only::Mass(found.rows[0].mass.as_ref().unwrap().key.clone());
        let members = rig.ask_between(text, &spans, Some(only), None, between(first + 21));
        assert_eq!((members.rows.len(), &*members.counts), (22, &[22][..]));
        let few = rig.ask_between(text, &spans, None, None, between(first + 19));
        assert_eq!((few.rows.len(), &*few.counts), (20, &[20][..]), "{text:?}");
    }
}

#[test]
fn without_a_word_the_newest_is_first_whatever_was_opened() {
    let (rig, spans) = of_two_kinds("search-no-word-order");
    rig.open("a/note 1.pdf");
    let newest_first = ["note 3.pdf", "note 1.pdf"];
    for text in ["", " ", "/"] {
        assert_eq!(names(&rig.ask_kind(text, &spans, None, PDF)), newest_first);
    }
    let opened_first = ["note 1.pdf", "note 3.pdf"];
    for text in ["note", "a/"] {
        assert_eq!(names(&rig.ask_kind(text, &spans, None, PDF)), opened_first);
    }
}

#[test]
fn without_a_word_a_span_alone_is_a_request_too() {
    let (rig, spans) = of_two_kinds("search-no-word-span");
    for (only, rows) in [
        (0, &["note 3.pdf"][..]),
        (1, &["note 1.pdf", "note 2.txt"]),
        (2, &[]),
    ] {
        let results = rig.ask_cut("", &spans, Some(only));
        assert_eq!(
            (names(&results), &*results.counts),
            (rows.to_vec(), &[1, 2, 0][..])
        );
        assert!(results.rows.iter().all(|row| row.score == Score::NONE));
    }
}

#[test]
fn a_text_finds_every_file_exactly_when_the_search_reads_no_word_in_it() {
    let rig = Rig::new("search-no-word", &["a"], &["a/zzz"]);
    let mut builder = RootFilesBuilder::new("/r".into(), 9);
    builder.add([Found {
        path: "/r/zzz".into(),
        modified: None,
        created: None,
        size: 0,
        kind: FileKind::Other,
        is_package: false,
        cloud_only: false,
    }]);
    let index = FileIndex::default().with_part(Arc::new(builder.finish()));
    for (text, has_word) in [
        ("", false),
        (" \t\n", false),
        ("/", false),
        (" // ", false),
        ("~/", false),
        ("../", false),
        ("\u{200e}", false),
        ("++", true),
        (" - ", true),
        ("...", true),
        ("one", true),
        ("one/", true),
    ] {
        assert_eq!(super::has_word(text), has_word, "{text:?}");
        assert_eq!(rig.ask(text).rows.is_empty(), has_word, "{text:?}");

        let (spans, opened) = (Spans::default(), HashSet::new());
        let found = find(&index, text, &spans, None, &opened, &|_| true, &|| true);
        assert_eq!(found.unwrap().hits.is_empty(), has_word, "{text:?}");
    }
}

#[test]
fn a_newer_request_stops_one_without_a_word() {
    let (rig, spans) = of_two_kinds("search-no-word-newer");
    for (only, kind) in [(None, None), (None, PDF), (Some(Only::Span(0)), None)] {
        rig.take_published();
        let next = rig.search.newest.load(Ordering::Relaxed) + 1;
        rig.search.probe.hold(Stage::Searching, next);
        rig.search.ask_kind("", &spans, only, kind, None);
        rig.search.probe.wait(Stage::Searching, next);
        let last = rig.search.ask("note 2", &spans, None);
        rig.search.probe.release();
        rig.search.probe.wait(Stage::Ended, last);
        assert!(!rig.search.probe.has_reached(Stage::Found, next));
        assert_eq!(rig.take_published(), [last]);
        assert_eq!(names(&rig.search.results()), ["note 2.txt"]);
    }
}

/// A rig with 23 files of one minute in "a", "one 22" the best of them, and "b/one".
fn massed(name: &str) -> Rig {
    let rig = Rig::new(name, &["a", "b"], &["a/one 0", "b/one"]);
    for number in 0..23 {
        rig.add_dated(&format!("a/one {number}"), DATE / 60 * 60 + number);
    }
    rig.read_again();
    rig
}

fn masses(results: &FileResults) -> Vec<(&str, Option<usize>)> {
    let row = |row: &'_ FileRow| row.mass.as_ref().map(|mass| mass.count);
    let rows = results.rows.iter();
    rows.map(|file| (file.name.as_str(), row(file))).collect()
}

#[test]
fn a_row_of_a_mass_tells_how_to_ask_for_its_files() {
    let rig = massed("search-mass");
    let whole = rig.ask("one");
    assert_eq!(masses(&whole), [("one", None), ("one 22", Some(23))]);
    assert_eq!(whole.counts, [24]);
    let key = whole.rows[1].mass.as_ref().unwrap().key.clone();
    assert_eq!(key.folder, rig.dir.join("a"));
    assert_eq!(key.minute, DATE as i64 / 60);

    let only = Some(Only::Mass(key));
    let generation = rig.search.ask("one", &Spans::default(), only.clone());
    rig.search.probe.wait(Stage::Ended, generation);
    let members = rig.search.results();
    assert_eq!((members.generation, &members.only), (generation, &only));
    assert_eq!((members.rows.len(), &members.counts), (23, &whole.counts));
    assert!(members.rows.iter().all(|row| row.mass.is_none()));

    rig.open("a/one 5");
    let opened = rig.ask("one");
    let expected = [("one", None), ("one 5", None), ("one 22", Some(22))];
    assert_eq!(masses(&opened), expected);
}

#[test]
fn a_forgotten_file_is_no_member_of_a_mass() {
    let rig = massed("search-mass-forget");
    rig.ask("one");
    let best = rig.dir.join("a/one 22");
    for _ in 0..2 {
        rig.search.forget(&best);
        let results = rig.search.results();
        assert_eq!(masses(&results), [("one", None), ("one 22", Some(22))]);
        assert_eq!(results.counts, [23], "one file is gone, once");
    }
    let next = rig.ask("one");
    assert_eq!(masses(&next), [("one", None), ("one 21", Some(22))]);

    let generation = rig.ask_held(Stage::Found, "one");
    rig.search.forget(&rig.dir.join("a/one 21"));
    rig.search.probe.release();
    rig.search.probe.wait(Stage::Ended, generation);
    let late = rig.search.results();
    assert_eq!(masses(&late), [("one", None), ("one 21", Some(21))]);
    assert_eq!(late.counts, [22]);

    rig.search.forget(&rig.dir.join("a/one 0"));
    let next = rig.ask("one");
    assert_eq!((next.rows.len(), &*next.counts), (21, &[21][..]));
    assert!(next.rows.iter().all(|row| row.mass.is_none()));
}

#[test]
fn of_requests_for_two_masses_the_newest_wins() {
    let rig = massed("search-mass-newest");
    for number in 0..21 {
        rig.add_dated(&format!("a/one more {number}"), DATE + 600);
    }
    rig.read_again();
    let whole = rig.ask("one");
    let keys: Vec<_> = (whole.rows.iter())
        .filter_map(|row| Some(row.mass.clone()?.key))
        .collect();
    let [first, second] = &keys[..] else {
        panic!("two masses: {}", keys.len());
    };
    let spans = Spans::default();
    for (before, last) in [(first, second), (second, first)] {
        for stage in [Stage::Searching, Stage::Found] {
            let next = rig.search.newest.load(Ordering::Relaxed) + 1;
            rig.search.probe.hold(stage, next);
            rig.search
                .ask("one", &spans, Some(Only::Mass(before.clone())));
            rig.search.probe.wait(stage, next);
            rig.take_published();
            let only = Some(Only::Mass(last.clone()));
            let last = rig.search.ask("one", &spans, only.clone());
            rig.search.probe.release();
            rig.search.probe.wait(Stage::Ended, last);
            assert_eq!(rig.take_published(), [last]);
            let results = rig.search.results();
            assert_eq!(results.only, only);
            let is_more = |row: &FileRow| row.name.contains("more");
            let more = only == Some(Only::Mass(whole.rows[1].mass.clone().unwrap().key));
            assert_eq!(results.rows.len(), if more { 21 } else { 23 });
            assert!(results.rows.iter().all(|row| is_more(row) == more));
        }
    }
}

#[test]
fn a_stop_empties_the_results_and_a_late_search_publishes_nothing() {
    for stage in [Stage::Searching, Stage::Found] {
        let rig = Rig::new("search-stop", &["a"], &["a/one"]);
        rig.ask("one");
        rig.search.forget(&rig.dir.join("a/one"));
        let old = rig.ask_held(stage, "one");
        rig.take_published();
        rig.search.stop();
        assert!(rig.search.results().rows.is_empty());
        assert!(rig.search.results().text.is_empty());
        assert_eq!(rig.take_published().len(), 1);
        for text in ["one", ""] {
            rig.search.ask(text, &Spans::default(), None);
        }
        rig.search.forget(&rig.dir.join("a/one"));
        assert!(rig.take_published().is_empty(), "nothing while off");

        rig.search.start();
        let new = rig.ask("one");
        assert_eq!(names(&new), ["one"], "what was forgotten is forgotten");
        rig.search.probe.release();
        rig.search.probe.wait(Stage::Ended, old);
        assert!(Arc::ptr_eq(&rig.search.results(), &new));
        assert_eq!(rig.take_published(), [new.generation]);
    }
}

#[test]
fn the_thread_ends_at_a_stop() {
    let rig = Rig::new("search-end", &["a"], &["a/one"]);
    rig.ask("one");
    assert!(Arc::strong_count(&rig.search) > 1);
    rig.search.stop();
    wait_for("the thread ends", || Arc::strong_count(&rig.search) == 1);
}

#[test]
fn a_panic_in_the_callback_ends_no_later_search() {
    let rig = Rig::new("search-panic", &["a"], &["a/one"]);
    let failing = Mutex::new(true);
    rig.search.on_change(move || {
        if std::mem::take(&mut *lock(&failing)) {
            panic!("a broken callback");
        }
    });
    let generation = rig.search.ask("one", &Spans::default(), None);
    wait_for("the answer", || {
        rig.search.results().generation == generation
    });
    assert_eq!(names(&rig.ask("on")), ["one"]);
}

#[test]
fn no_log_line_holds_a_name_or_the_text() {
    capture_logs();
    let rig = Rig::lately(
        "search-log",
        &["a"],
        &["a/qzxunlogged 1", "a/qzxunlogged 2"],
    );
    let first = rig.ask_held(Stage::Searching, "qzxunlog");
    rig.search.ask("qzxunlogge", &Spans::default(), None);
    rig.search.probe.release();
    rig.search.probe.wait(Stage::Ended, first);
    assert_eq!(rig.ask("qzxunlogged").rows.len(), 2);
    rig.open("a/qzxunlogged 1");
    assert_eq!(rig.ask_recent().files.len(), 2);
    rig.search.forget(&rig.dir.join("a/qzxunlogged 1"));
    assert_eq!(rig.ask("qzxunlogged").rows.len(), 1);
    rig.search.stop();
    assert!(logged().iter().all(|line| !line.contains("qzxunlog")));
}

#[test]
fn the_files_to_go_on_with_are_published_once_the_newest_first() {
    let rig = Rig::lately("recent-once", &["a", "b"], &["a/old", "a/opened", "b/new"]);
    rig.add_dated("b/new", DATE + 9);
    rig.read_again();
    rig.open("a/opened");
    assert_eq!(*rig.search.recent(), RecentFiles::default());
    let recent = rig.ask_recent();
    let files = recent.files.iter();
    let files: Vec<_> = files
        .map(|file| (file.row.name.as_str(), file.reason, file.moment))
        .collect();
    let date = DATE as i64;
    let expected = [
        ("opened", Reason::Opened, date + 60),
        ("new", Reason::Changed, date + 9),
        ("old", Reason::Changed, date),
    ];
    assert_eq!(files, expected);
    let used = Used {
        count: 1,
        last_used: DATE + 60,
    };
    let row = &recent.files[0].row;
    assert_eq!(row.path, rig.dir.join("a/opened"));
    assert_eq!((row.used, row.time), (Some(used), Some(date)));
    assert_eq!((row.score, row.span, &row.mass), (Score::NONE, 0, &None));
    assert_eq!(recent.files[1].row.used, None);
    assert_eq!(rig.take_published_recent(), [recent.generation]);
}

#[test]
fn the_newest_request_for_the_files_to_go_on_with_wins() {
    let rig = Rig::lately("recent-newest", &["a"], &["a/one"]);
    for stage in [Stage::Picking, Stage::Picked] {
        let first = rig.ask_recent_held(stage);
        let waits = rig.search.ask_recent();
        let last = rig.search.ask_recent();
        assert!(rig.take_published_recent().is_empty());
        rig.search.probe.release();
        rig.search.probe.wait(Stage::PickEnded, last);
        let probe = &rig.search.probe;
        assert!(probe.has_reached(Stage::PickEnded, first));
        let was_picked = stage == Stage::Picked;
        assert_eq!(probe.has_reached(Stage::Picked, first), was_picked);
        assert!(!probe.has_reached(Stage::PickEnded, waits), "never started");
        assert_eq!(rig.take_published_recent(), [last], "{stage:?}");
    }
}

#[test]
fn a_request_for_the_files_to_go_on_with_stops_no_search() {
    for stage in [Stage::Searching, Stage::Found] {
        let rig = Rig::lately("recent-beside", &["a"], &["a/one", "a/two"]);
        let search = rig.ask_held(stage, "one");
        let pick = rig.search.ask_recent();
        rig.search.probe.release();
        rig.search.probe.wait(Stage::PickEnded, pick);
        assert_eq!(names(&rig.search.results()), ["one"]);
        assert_eq!(rig.search.results().generation, search);
        assert_eq!(rig.search.recent().generation, pick);
        assert_eq!(rig.search.recent().files.len(), 2);
        assert_eq!(rig.take_published(), [search, search]);
        assert_eq!(rig.take_published_recent(), [0, pick]);
    }
}

#[test]
fn a_text_that_waits_is_searched_before_the_files_to_go_on_with() {
    let rig = Rig::lately("recent-second", &["a"], &["a/one"]);
    rig.ask_held(Stage::Searching, "o");
    let pick = rig.search.ask_recent();
    let search = rig.search.ask("one", &Spans::default(), None);
    rig.search.probe.release();
    rig.search.probe.wait(Stage::PickEnded, pick);
    assert_eq!(rig.take_published(), [search, search]);
    assert_eq!(rig.take_published_recent(), [0, pick]);
}

#[test]
fn a_typed_text_stops_the_pick_which_is_done_after_the_search() {
    let rig = Rig::lately("recent-gives-way", &["a"], &["a/one"]);
    let before = rig.ask_recent().generation;
    let held = rig.ask_recent_held(Stage::Picking);
    rig.take_published();
    rig.take_published_recent();
    let search = rig.search.ask("one", &Spans::default(), None);
    rig.search.probe.release();
    rig.search.probe.wait(Stage::Picked, held);
    assert_eq!(names(&rig.search.results()), ["one"]);
    wait_for("the files", || rig.search.recent().generation == held);
    // The thread is done with the pick before it comes to this.
    rig.ask("on");
    assert_eq!(rig.take_published(), [search, search, search + 1]);
    assert_eq!(rig.take_published_recent(), [before, held, held]);
}

#[test]
fn a_text_without_a_word_stops_the_pick_too() {
    let rig = Rig::lately("recent-blank", &["a"], &["a/one"]);
    let held = rig.ask_recent_held(Stage::Picking);
    let search = rig.search.ask("", &Spans::default(), None);
    rig.take_published_recent();
    rig.search.probe.release();
    rig.search.probe.wait(Stage::Picked, held);
    assert_eq!(names(&rig.search.results()), ["one"]);
    wait_for("the files", || rig.search.recent().generation == held);
    rig.ask("on");
    assert_eq!(rig.take_published(), [search, search, search + 1]);
    assert_eq!(rig.take_published_recent(), [0, held, held]);
}

#[test]
fn the_two_kinds_of_request_are_counted_apart() {
    let rig = Rig::lately("recent-counters", &["a"], &["a/one"]);
    let search = rig.ask("one").generation;
    let first = rig.ask_recent().generation;
    let second = rig.ask_recent().generation;
    assert!(second > first);
    assert!(rig.search.is_newest(search));
    assert_eq!(rig.ask("on").generation, search + 1);
    assert_eq!(rig.ask_recent().generation, second + 1);
}

#[test]
fn a_forgotten_file_leaves_the_files_to_go_on_with() {
    let rig = Rig::lately("recent-forget", &["a"], &["a/one", "a/two"]);
    let before = rig.ask_recent();
    rig.take_published_recent();
    let path = rig.dir.join("a/one");
    rig.search.forget(&path);
    let after = rig.search.recent();
    assert_eq!(recent_names(&after), ["two"]);
    assert_eq!(after.generation, before.generation);
    assert_eq!(before.files.len(), 2, "a published answer never changes");
    assert_eq!(rig.take_published_recent(), [after.generation]);
    rig.search.forget(&path);
    assert!(rig.take_published_recent().is_empty(), "nothing changed");
    assert_eq!(recent_names(&rig.ask_recent()), ["two"]);

    rig.read_again();
    assert_eq!(rig.ask_recent().files.len(), 2);
}

#[test]
fn a_forgotten_file_leaves_both_answers_at_once() {
    let rig = Rig::lately("recent-forget-both", &["a"], &["a/one", "a/two"]);
    rig.ask("one");
    rig.ask_recent();
    rig.take_published();
    rig.search.forget(&rig.dir.join("a/one"));
    assert!(rig.search.results().rows.is_empty());
    assert_eq!(recent_names(&rig.search.recent()), ["two"]);
    assert_eq!(rig.take_published().len(), 1);
}

#[test]
fn a_file_forgotten_during_the_pick_is_not_in_its_answer() {
    let rig = Rig::lately("recent-forget-late", &["a"], &["a/one", "a/two"]);
    for stage in [Stage::Picking, Stage::Picked] {
        rig.read_again();
        assert_eq!(rig.ask_recent().files.len(), 2);
        let generation = rig.ask_recent_held(stage);
        rig.search.forget(&rig.dir.join("a/one"));
        rig.search.probe.release();
        rig.search.probe.wait(Stage::PickEnded, generation);
        let recent = rig.search.recent();
        assert_eq!(recent.generation, generation);
        assert_eq!(recent_names(&recent), ["two"], "{stage:?}");
    }
}

#[test]
fn a_stop_empties_the_files_to_go_on_with_and_a_late_pick_publishes_nothing() {
    for stage in [Stage::Picking, Stage::Picked] {
        let rig = Rig::lately("recent-stop", &["a"], &["a/one"]);
        assert_eq!(rig.ask_recent().files.len(), 1);
        let old = rig.ask_recent_held(stage);
        rig.take_published_recent();
        rig.search.stop();
        let stopped = rig.search.recent();
        assert!(stopped.files.is_empty());
        assert!(stopped.generation > old);
        assert_eq!(rig.take_published_recent(), [stopped.generation]);
        let off = rig.search.ask_recent();
        assert!(off > stopped.generation);
        assert!(!lock(&rig.search.inner).working, "no thread while off");
        assert!(rig.take_published_recent().is_empty(), "nothing while off");

        rig.search.start();
        let new = rig.ask_recent();
        assert_eq!(recent_names(&new), ["one"]);
        rig.search.probe.release();
        rig.search.probe.wait(Stage::PickEnded, old);
        assert!(!rig.search.probe.has_reached(Stage::PickEnded, off));
        assert!(Arc::ptr_eq(&rig.search.recent(), &new));
        assert_eq!(rig.take_published_recent(), [new.generation]);
    }
}

#[test]
fn nothing_to_go_on_with_is_an_answer_too() {
    let empty = Rig::lately("recent-empty", &[], &[]);
    let long_ago = Rig::new("recent-long-ago", &["a"], &["a/one"]);
    let month = 31 * 24 * 60 * 60;
    (long_ago.system).set(|world| world.clock = DATE - START + month);
    for rig in [empty, long_ago] {
        let recent = rig.ask_recent();
        assert!(recent.generation > 0 && recent.files.is_empty());
        assert_eq!(rig.take_published_recent(), [recent.generation]);
    }
}

#[test]
fn a_panic_in_the_callback_ends_no_later_pick() {
    let rig = Rig::lately("recent-panic", &["a"], &["a/one"]);
    let failing = Mutex::new(true);
    rig.search.on_change(move || {
        if std::mem::take(&mut *lock(&failing)) {
            panic!("a broken callback");
        }
    });
    let generation = rig.search.ask_recent();
    wait_for("the answer", || {
        rig.search.recent().generation == generation
    });
    assert_eq!(recent_names(&rig.ask_recent()), ["one"]);
    assert!(!rig.search.probe.has_reached(Stage::PickEnded, generation));
}

#[test]
fn a_new_index_or_use_starts_no_pick() {
    let rig = Rig::lately("recent-index", &["a"], &["a/one"]);
    let before = rig.ask_recent();
    rig.take_published_recent();
    rig.add("a/two");
    rig.read_again();
    rig.open("a/one");
    assert_eq!(rig.files.index().len(), 2);
    // Were a pick waiting, the thread would have done it by the end of the second search.
    rig.ask("one");
    rig.ask("two");
    assert!(Arc::ptr_eq(&rig.search.recent(), &before));
    let next = rig.ask_recent();
    assert_eq!(next.generation, before.generation + 1);
    assert_eq!(next.files.len(), 2);
}

impl Rig {
    /// Asks for `text` with `whole` to fall back on and waits until the search is over.
    #[track_caller]
    fn ask_phrase(
        &self,
        text: &str,
        spans: &Spans,
        only: Option<Only>,
        kind: Option<FileKind>,
        between: Option<Between>,
        whole: &str,
    ) -> Arc<FileResults> {
        let search = &self.search;
        let generation = search.ask_phrase(text, spans, only, kind, between, Some(whole));
        search.probe.wait(Stage::Ended, generation);
        let results = search.results();
        assert_eq!((results.generation, &results.spans), (generation, spans));
        assert_eq!(self.take_published(), [generation], "one answer");
        results
    }
}

#[test]
fn a_phrase_without_a_file_of_its_kind_is_searched_as_a_name() {
    let rig = Rig::new("search-whole-kind", &["a"], &["a/Pdf script.txt"]);
    let spans = Spans::default();
    let ask = |text, whole| rig.ask_phrase(text, &spans, None, PDF, None, whole);
    let found = ask("script", "pdf script");
    assert_eq!(names(&found), ["Pdf script.txt"]);
    assert_eq!((found.is_whole, &*found.text), (true, "pdf script"));
    assert_eq!(
        (&found.only, found.kind, found.between),
        (&None, None, None)
    );
    assert_eq!(found.counts, [1]);

    let neither = ask("walrus", "pdf walrus");
    assert!(neither.rows.is_empty() && !neither.is_whole);
    assert_eq!((&*neither.text, neither.kind), ("walrus", PDF));

    rig.add("a/My script.pdf");
    rig.read_again();
    let phrase = ask("script", "pdf script");
    assert_eq!(names(&phrase), ["My script.pdf"]);
    assert_eq!((phrase.is_whole, &*phrase.text), (false, "script"));
}

#[test]
fn a_phrase_without_a_file_of_its_time_is_searched_as_a_name() {
    let rig = Rig::new("search-whole-time", &["a"], &["a/March budget"]);
    rig.add_dated("a/budget", DATE + 10);
    rig.read_again();
    let date = DATE as i64;
    let spans = Spans::new(date + 10, vec![date + 1, date]);
    let ask = |only, between| {
        let found = rig.ask_phrase("budget", &spans, only, None, between, "march budget");
        let names: Vec<String> = names(&found).into_iter().map(Into::into).collect();
        (names, found.is_whole, found.counts.clone())
    };
    let whole = (vec!["March budget".to_string()], true, vec![0, 1, 0]);
    assert_eq!(ask(None, after_date(1, 9)), whole);
    assert_eq!(
        ask(Some(Only::Span(2)), None),
        whole,
        "other spans have files"
    );
    let later = |counts| (vec!["budget".to_string()], false, counts);
    assert_eq!(ask(None, after_date(1, 10)), later(vec![1, 0, 0]));
    assert_eq!(ask(Some(Only::Span(0)), None), later(vec![1, 1, 0]));
}
