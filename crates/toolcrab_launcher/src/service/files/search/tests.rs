use std::time::{Duration, UNIX_EPOCH};

use toolcrab_core::testing::{TempDir, capture_logs, logged};

use super::super::roots::FolderState;
use super::super::service::tests::{FakeDisk, slow_files};
use super::super::{Found, RootFilesBuilder};
use super::*;
use crate::service::launcher::tests::{FakeSystem, wait_for};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    /// `find` asks whether the search is still wanted.
    Searching,
    /// `find` came to its end; nothing is published yet.
    Found,
    /// The thread is done with the request.
    Ended,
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
    /// A search that comes to this stage goes on only when this changes.
    held: Option<(Stage, u64)>,
}

impl Probe {
    pub(super) fn reach(&self, stage: Stage, generation: u64) {
        let mut state = lock(&self.state);
        state.stages.push((stage, generation));
        let held = |state: &mut Reached| state.held == Some((stage, generation));
        drop(self.changed.wait_while(state, held).unwrap());
    }

    fn hold(&self, stage: Stage, generation: u64) {
        lock(&self.state).held = Some((stage, generation));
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
        rig.search.on_change(move || {
            let results = search.upgrade().unwrap().results();
            lock(&published).push(results);
        });
        rig.search.start();
        rig
    }

    /// The date is in the future: the later of two dates counts, and that of the creation cannot be
    /// set.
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

    // Two old uses weigh less than one new.
    rig.system.set(|world| world.clock = 90 * 24 * 60 * 60);
    rig.open("a/note 2");
    let later = ["note 2", "note 4", "note 3", "note 1", "my note"];
    assert_eq!(names(&rig.ask("note")), later);
}

#[test]
fn a_blank_text_is_answered_at_once_and_stops_the_search() {
    let rig = Rig::new("search-blank", &["a"], &["a/one"]);
    rig.ask("one");
    let held = rig.ask_held(Stage::Searching, "on");
    rig.search.ask("o", &Spans::default(), None);
    rig.take_published();
    for blank in ["", " \t\n"] {
        let generation = rig.search.ask(blank, &Spans::default(), None);
        let results = rig.search.results();
        assert_eq!((results.generation, &*results.text), (generation, blank));
        assert!(results.rows.is_empty());
        assert_eq!(rig.take_published(), [generation]);
    }
    assert!(lock(&rig.search.inner).waiting.is_none());
    rig.search.probe.release();
    let last = rig.ask("one").generation;
    assert_eq!(rig.search.probe.searches(), [1, held, last]);
    assert_eq!(rig.take_published(), [last]);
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
    // The other folder alone is read again.
    let part = rig.files.index().part(&rig.dir.join("a")).unwrap().clone();
    rig.files.set_folders(true, vec![rig.dir.join("a")]);
    rig.files
        .set_folders(true, vec![rig.dir.join("a"), rig.dir.join("b")]);
    rig.wait_read();
    let index = rig.files.index();
    assert!(Arc::ptr_eq(index.part(&rig.dir.join("a")).unwrap(), &part));
    assert_eq!(names(&rig.ask("one")), ["one 2", "one 3"]);

    // The file is there after all.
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
    // No walk of `a` enters the hidden folder.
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
    rig.search.ask("", &spans, Some(Only::Span(1)));
    let blank = rig.search.results();
    assert_eq!((&blank.spans, &*blank.counts), (&spans, &[0, 0, 0][..]));
    assert_eq!(blank.only, Some(Only::Span(1)));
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
        // The row stands for the files that are left.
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
    let rig = Rig::new(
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
    rig.search.forget(&rig.dir.join("a/qzxunlogged 1"));
    assert_eq!(rig.ask("qzxunlogged").rows.len(), 1);
    rig.search.stop();
    assert!(logged().iter().all(|line| !line.contains("qzxunlog")));
}
