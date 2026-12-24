use std::cell::Cell;
use std::sync::Arc;
use std::time::Instant;

use super::super::kind::FileKind;
use super::super::{Found, RootFilesBuilder};
use super::*;

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// The first second of a minute.
const NOW: i64 = 1_800_000_000;

fn dated(path: &str, modified: Option<i64>, created: Option<i64>) -> Found {
    Found {
        path: path.into(),
        modified,
        created,
        size: 1,
        kind: FileKind::Other,
        is_package: false,
        cloud_only: false,
    }
}

fn file(path: &str, modified: i64) -> Found {
    dated(path, Some(modified), None)
}

fn folder(path: &str, modified: i64) -> Found {
    Found {
        kind: FileKind::Folder,
        ..file(path, modified)
    }
}

/// `count` files in several inner folders of `root`.
fn mass(root: &str, count: usize, time: i64) -> Vec<Found> {
    let path = |number| format!("{root}/{}/{}/m{number}", number % 3, number % 7);
    (0..count).map(|number| file(&path(number), time)).collect()
}

fn with_part(index: &FileIndex, root: &str, files: impl IntoIterator<Item = Found>) -> FileIndex {
    let mut builder = RootFilesBuilder::new(root.into(), usize::MAX);
    builder.add(files);
    index.with_part(Arc::new(builder.finish()))
}

fn index(files: impl IntoIterator<Item = Found>) -> FileIndex {
    with_part(&FileIndex::default(), "/r", files)
}

type Row = (String, Reason, i64);

fn row(path: &str, reason: Reason, moment: i64) -> Row {
    (path.into(), reason, moment)
}

fn pick_at(index: &FileIndex, opened: &[(&str, u64)], now: u64) -> Vec<Row> {
    pick_kept(index, opened, now, &|_| true)
}

fn pick_kept(
    index: &FileIndex,
    opened: &[(&str, u64)],
    now: u64,
    keep: &dyn Fn(&Entry) -> bool,
) -> Vec<Row> {
    let opened = opened.iter().map(|(path, at)| (Path::new(*path), *at));
    let files = recent(index, &opened.collect(), now, keep, &|| true).unwrap();
    let row = |file: &Recent| {
        let path = file.entry.path().to_string_lossy().replace('\\', "/");
        (path, file.reason, file.moment)
    };
    files.iter().map(row).collect()
}

fn pick(index: &FileIndex, opened: &[(&str, i64)]) -> Vec<Row> {
    let opened: Vec<_> = opened
        .iter()
        .map(|(path, at)| (*path, *at as u64))
        .collect();
    pick_at(index, &opened, NOW as u64)
}

#[test]
fn opened_and_changed_files_come_newest_first() {
    let index = index([
        file("/r/opened", NOW - 300 * DAY),
        file("/r/a/changed", NOW - HOUR),
        file("/r/old", NOW - 300 * DAY),
    ]);
    assert_eq!(
        pick(&index, &[("/r/opened", NOW - 2 * DAY)]),
        [
            row("/r/a/changed", Reason::Changed, NOW - HOUR),
            row("/r/opened", Reason::Opened, NOW - 2 * DAY),
        ]
    );
}

#[test]
fn a_file_is_added_when_nothing_changed_it_since() {
    let (early, late) = (NOW - 2 * HOUR, NOW - HOUR);
    for (modified, created, reason) in [
        (Some(early), Some(late), Reason::Added),
        (Some(late), Some(early), Reason::Changed),
        (Some(late), Some(late), Reason::Added),
        (Some(late), None, Reason::Changed),
        (None, Some(late), Reason::Added),
    ] {
        let index = index([dated("/r/a", modified, created)]);
        assert_eq!(pick(&index, &[]), [row("/r/a", reason, late)]);
    }
}

#[test]
fn a_mass_in_any_folders_of_a_part_is_left_out() {
    assert_eq!(pick(&index(mass("/r", 21, NOW - HOUR)), &[]), []);
    assert_eq!(pick(&index(mass("/r", 20, NOW - HOUR)), &[]).len(), 5);
    // More than a small counter holds.
    for count in [255, 256, 257, 276] {
        assert_eq!(pick(&index(mass("/r", count, NOW - HOUR)), &[]), []);
    }
}

#[test]
fn files_of_two_parts_are_no_mass() {
    let first = index(mass("/r", 11, NOW - HOUR));
    let both = with_part(&first, "/s", mass("/s", 10, NOW - HOUR));
    assert_eq!(pick(&both, &[]).len(), 5);
}

#[test]
fn files_of_two_minutes_are_no_mass() {
    let minute = NOW - HOUR;
    let files = |second: i64| {
        let mut files = mass("/r/a", 11, minute + 59);
        files.extend(mass("/r/b", 10, minute + second));
        index(files)
    };
    assert_eq!(pick(&files(60), &[]).len(), 5);
    assert_eq!(pick(&files(0), &[]), []);
}

#[test]
fn a_mass_is_counted_whole_at_both_ends_of_the_time() {
    let now = NOW + 30;
    for end in [now, now - 30 * DAY] {
        let mut files = mass("/r/a", 11, end);
        files.extend(mass("/r/b", 10, end - 1));
        assert_eq!(pick_at(&index(files), &[], now as u64), []);
        let mut files = mass("/r/a", 11, end);
        files.extend(mass("/r/b", 10, end + 1));
        assert_eq!(pick_at(&index(files), &[], now as u64), []);
    }
}

#[test]
fn folders_do_not_make_a_mass() {
    let mut files = mass("/r", 20, NOW - HOUR);
    files.extend((0..20).map(|number| folder(&format!("/r/f{number}"), NOW - HOUR)));
    assert_eq!(pick(&index(files), &[]).len(), 5);
}

#[test]
fn single_files_are_found_behind_a_large_mass() {
    let mut files = mass("/r", 3_000, NOW - MINUTE);
    files.extend((1..=3).map(|day| file(&format!("/r/single{day}"), NOW - day * DAY)));
    assert_eq!(
        pick(&index(files), &[]),
        [1, 2, 3].map(|day| row(&format!("/r/single{day}"), Reason::Changed, NOW - day * DAY))
    );
}

#[test]
fn a_file_saved_in_the_minute_of_a_mass_is_left_out() {
    let mut files = mass("/r/project", 21, NOW - HOUR);
    files.push(file("/r/letter", NOW - HOUR + 30));
    files.push(file("/r/later", NOW - HOUR + 60));
    assert_eq!(
        pick(&index(files), &[]),
        [row("/r/later", Reason::Changed, NOW - HOUR + 60)]
    );
}

#[test]
fn an_opened_file_of_a_mass_is_given_as_opened() {
    let index = index(mass("/r", 21, NOW - HOUR));
    assert_eq!(
        pick(&index, &[("/r/0/3/m3", NOW - DAY)]),
        [row("/r/0/3/m3", Reason::Opened, NOW - DAY)]
    );
    assert_eq!(pick(&index, &[("/r/0/3/m3", NOW - 31 * DAY)]), []);
}

#[test]
fn only_the_last_30_days_up_to_now_count() {
    let start = NOW - 30 * DAY;
    for (time, shown) in [
        (NOW + 1, false),
        (NOW, true),
        (start + 1, true),
        (start, true),
        (start - 1, false),
    ] {
        let index = index([file("/r/a", time)]);
        let expected = shown.then(|| row("/r/a", Reason::Changed, time));
        assert_eq!(pick(&index, &[]), Vec::from_iter(expected), "{time}");
    }
    let index = index([file("/r/a", 0)]);
    for (time, shown) in [(start + 1, true), (start, true), (start - 1, false)] {
        let expected = shown.then(|| row("/r/a", Reason::Opened, time));
        let picked = pick(&index, &[("/r/a", time)]);
        assert_eq!(picked, Vec::from_iter(expected), "{time}");
    }
}

#[test]
fn a_date_after_now_does_not_hide_the_other_date() {
    let (past, ahead) = (NOW - 5 * MINUTE, NOW + 2 * HOUR);
    for (modified, created, reason) in
        [(ahead, past, Reason::Added), (past, ahead, Reason::Changed)]
    {
        let index = index([dated("/r/a", Some(modified), Some(created))]);
        assert_eq!(pick(&index, &[]), [row("/r/a", reason, past)]);
    }
}

#[test]
fn a_file_with_both_dates_after_now_is_given_only_when_opened() {
    let index = index([dated("/r/a", Some(NOW + 2 * HOUR), Some(NOW + HOUR))]);
    assert_eq!(pick(&index, &[]), []);
    assert_eq!(
        pick(&index, &[("/r/a", NOW - DAY)]),
        [row("/r/a", Reason::Opened, NOW - DAY)]
    );
}

#[test]
fn files_added_in_a_mass_with_a_date_after_now_are_left_out() {
    let files = |count| {
        let mut files = mass("/r", count, NOW + 2 * HOUR);
        for file in &mut files {
            file.created = Some(NOW - HOUR);
        }
        index(files)
    };
    assert_eq!(pick(&files(20), &[]).len(), 5);
    assert_eq!(pick(&files(21), &[]), []);
    assert_eq!(
        pick(&files(21), &[("/r/0/3/m3", NOW - DAY)]),
        [row("/r/0/3/m3", Reason::Opened, NOW - DAY)]
    );
}

#[test]
fn old_files_changed_just_after_now_still_belong_to_a_mass() {
    let mut files = mass("/r/a", 11, NOW);
    files.extend(mass("/r/b", 10, NOW + 1));
    for file in &mut files {
        file.created = Some(NOW - 300 * DAY);
    }
    assert_eq!(pick(&index(files), &[]), []);
}

#[test]
fn a_file_opened_after_now_counts_as_opened_now() {
    let index = index([file("/r/a", 0), file("/r/b", NOW)]);
    assert_eq!(
        pick(&index, &[("/r/b", NOW + 100), ("/r/a", NOW + 100)]),
        [
            row("/r/a", Reason::Opened, NOW),
            row("/r/b", Reason::Opened, NOW),
        ]
    );
}

#[test]
fn odd_times_do_not_panic_or_wrap() {
    let odd = index([
        dated("/r/none", None, None),
        file("/r/least", i64::MIN),
        file("/r/low", i64::MIN + 1),
        file("/r/negative", -1),
        file("/r/most", i64::MAX),
    ]);
    assert_eq!(pick(&odd, &[]), []);
    let negative = row("/r/negative", Reason::Changed, -1);
    assert_eq!(pick_at(&odd, &[], 0), std::slice::from_ref(&negative));
    assert_eq!(
        pick_at(&odd, &[("/r/none", u64::MAX)], 0),
        [row("/r/none", Reason::Opened, 0), negative]
    );
    let most = row("/r/most", Reason::Changed, i64::MAX);
    let opened = [("/r/none", u64::MAX), ("/r/low", 0)];
    for now in [i64::MAX as u64, u64::MAX] {
        assert_eq!(
            pick_at(&odd, &opened, now),
            [row("/r/none", Reason::Opened, i64::MAX), most.clone()]
        );
    }
    // Far apart, though both are past the largest file time.
    assert_eq!(
        pick_at(&odd, &[("/r/none", i64::MAX as u64)], u64::MAX),
        [most]
    );
}

#[test]
fn a_folder_is_given_only_when_opened_and_a_package_is_a_file() {
    let index = index([
        folder("/r/changed", NOW - HOUR),
        folder("/r/opened", NOW - HOUR),
        Found {
            is_package: true,
            ..file("/r/notes.rtfd", NOW - DAY)
        },
    ]);
    assert_eq!(
        pick(&index, &[("/r/opened", NOW - 2 * DAY)]),
        [
            row("/r/notes.rtfd", Reason::Changed, NOW - DAY),
            row("/r/opened", Reason::Opened, NOW - 2 * DAY),
        ]
    );
}

#[test]
fn only_the_exact_path_is_the_opened_file() {
    let index = index([file("/r/a/same", 0), file("/r/b/same", 0)]);
    let opened = [
        ("/r/gone", NOW),
        ("/r/same", NOW),
        ("/r/b/same", NOW - HOUR),
    ];
    assert_eq!(
        pick(&index, &opened),
        [row("/r/b/same", Reason::Opened, NOW - HOUR)]
    );
}

#[test]
fn a_file_is_given_once_with_the_later_reason() {
    let index = index([file("/r/a", NOW - HOUR)]);
    for (opened, reason, moment) in [
        (NOW - HOUR - 1, Reason::Changed, NOW - HOUR),
        (NOW - HOUR, Reason::Opened, NOW - HOUR),
        (NOW - HOUR + 1, Reason::Opened, NOW - HOUR + 1),
    ] {
        assert_eq!(
            pick(&index, &[("/r/a", opened)]),
            [row("/r/a", reason, moment)]
        );
    }
}

#[test]
fn the_five_newest_come_in_the_order_of_the_index() {
    let times = [3, 9, 1, 9, 5, 9, 2, 4].map(|hours| NOW - hours * HOUR);
    let files = |root: &str| {
        let file = |(number, time): (usize, &i64)| file(&format!("{root}/{number}"), *time);
        times.iter().enumerate().map(file).collect::<Vec<_>>()
    };
    let paths = |index: &FileIndex| -> Vec<String> {
        let rows = pick(index, &[]).into_iter();
        rows.map(|(path, ..)| path).collect()
    };
    let one = index(files("/r"));
    assert_eq!(paths(&one), ["/r/2", "/r/6", "/r/0", "/r/7", "/r/4"]);
    let two = with_part(&one, "/a", files("/a"));
    assert_eq!(paths(&two), ["/r/2", "/a/2", "/r/6", "/a/6", "/r/0"]);
    let equal = index((0..8).map(|number| file(&format!("/r/{}", 9 - number), NOW)));
    assert_eq!(paths(&equal), ["/r/9", "/r/8", "/r/7", "/r/6", "/r/5"]);
}

#[test]
fn what_is_not_kept_counts_for_nothing() {
    let index = index(mass("/r", 21, NOW - HOUR));
    let now = NOW as u64;
    let opened = [("/r/0/3/m3", now)];
    assert_eq!(pick_kept(&index, &opened, now, &|_| false), []);
    let rows = pick_kept(&index, &opened, now, &|entry| entry.text() != "m3");
    assert_eq!(rows.len(), 5);
    assert!(rows.iter().all(|(path, ..)| path != "/r/0/3/m3"));
}

#[test]
fn a_search_that_is_no_longer_wanted_stops() {
    let index = index(mass("/r", 2 * BLOCK + 1, NOW));
    let asked_in_all = 2 * 3;
    for limit in 0..=asked_in_all {
        let asked = Cell::new(0);
        let wanted = || asked.replace(asked.get() + 1) < limit;
        let files = recent(&index, &HashMap::new(), NOW as u64, &|_| true, &wanted);
        assert_eq!(files.is_some(), limit == asked_in_all, "{limit}");
        assert_eq!(asked.get(), asked_in_all.min(limit + 1), "{limit}");
    }
}

#[test]
fn an_empty_index_gives_nothing() {
    assert_eq!(pick(&FileIndex::default(), &[("/r/a", NOW)]), []);
}

#[test]
#[ignore = "prints numbers for a person to compare; needs --release"]
fn measure_time_of_recent_at_a_million_files() {
    const COUNT: usize = 1_000_000;
    let path = |number: usize| {
        let folder = number % 20_011;
        format!("/r/{}/{folder}/Report {number} final.pdf", folder % 97)
    };
    let time = |number: usize| match number {
        400_000..500_000 => NOW - DAY,
        _ if number.is_multiple_of(22) => NOW - (number as i64 * 7919) % (30 * DAY),
        _ => NOW - 31 * DAY - number as i64,
    };
    let index = index((0..COUNT).map(|number| file(&path(number), time(number))));
    let lately = (0..COUNT).filter(|number| time(*number) >= NOW - 30 * DAY);
    println!("files of the 30 days: {}", lately.count());

    let paths: Vec<String> = (0..500).map(|number| path(number * 1_999)).collect();
    let opened: HashMap<&Path, u64> = paths
        .iter()
        .zip(1..)
        .map(|(path, hours)| (Path::new(path), (NOW - hours * HOUR) as u64))
        .collect();
    let gone: HashSet<&OsStr> = HashSet::from([OsStr::new("gone")]);
    let keep = |entry: &Entry| !gone.contains(entry.name());
    let run = |_| {
        let start = Instant::now();
        let files = recent(&index, &opened, NOW as u64, &keep, &|| true).unwrap();
        assert_eq!(files.len(), MAX_RECENT);
        start.elapsed()
    };
    // The least of a few, as other programs run at the same time.
    let mut times: Vec<_> = (0..9).map(run).collect();
    times.sort_unstable();
    println!("least {:.1?}, usual {:.1?}", times[0], times[4]);
}
