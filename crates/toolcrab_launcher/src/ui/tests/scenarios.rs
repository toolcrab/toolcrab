//! For each phrase of `scenarios.tsv` the files the section lists, from the text in the field to
//! the tiles, over the files of `scenario_files.tsv`.

use std::collections::BTreeSet;
use std::fs::File;
use std::time::UNIX_EPOCH;

use toolcrab_core::calendar::days_from_civil;

use super::files::{FileRig, KIND_CHIP, TIME_CHIP};
use super::*;
use crate::service::files::find::Only;
use crate::service::launcher::tests::START;

const FILES: &str = include_str!("scenario_files.tsv");
const SCENARIOS: &str = include_str!("scenarios.tsv");

fn lines(table: &'static str) -> impl Iterator<Item = Vec<&'static str>> {
    let lines = table.lines().filter(|line| !line.starts_with('#'));
    lines.map(|line| line.split('\t').collect())
}

/// The seconds since 1970 of a local time.
pub(super) fn local(day: i64, hour: i64, minute: i64) -> u64 {
    let seconds = day * 86_400 + hour * 3600 + minute * 60;
    let offset = utc_offset(seconds);
    u64::try_from(seconds - i64::from(offset)).unwrap()
}

/// What a row shows: the text of the chips of the kind and the time, and the sorted names.
#[derive(Debug, PartialEq)]
struct Shown {
    kind: String,
    time: String,
    names: Vec<String>,
}

/// A section that lists files alone, over the files of `FILES`, at noon of the day `today`.
fn open(name: &str, today: i64, cx: &mut TestAppContext) -> FileRig {
    let mut rig = FileRig::open(name, &[], true, false, cx);
    let docs = rig.dir.join("docs");
    for file in std::fs::read_dir(&docs).unwrap() {
        std::fs::remove_file(file.unwrap().path()).unwrap();
    }
    // Each file has a minute of its own, so that no two can share a row.
    for (minute, line) in lines(FILES).enumerate() {
        let [path, days, hour] = line[..] else {
            panic!("{line:?}")
        };
        let day = today - days.parse::<i64>().unwrap();
        let time = local(day, hour.parse().unwrap(), minute.try_into().unwrap());
        let path = docs.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let file = File::create(path).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(time))
            .unwrap();
    }
    let clock = local(today, 12, 0) - START;
    rig.rig.system.set(|world| world.clock = clock);
    rig.read_new_files();
    rig.rig.click_chip(Filter::Files);
    rig
}

/// Types `phrase` in place of the one before and reads what is shown once it is answered.
fn show(rig: &mut FileRig, phrase: &str) -> Shown {
    let view = rig.rig.view.clone();
    rig.rig
        .window
        .update(|window, cx| view.update(cx, |view, cx| view.clear(window, cx)));
    rig.rig.window.simulate_input(phrase);
    let only = rig.view(|view| view.answer.only);
    rig.wait(phrase, |rig| rig.is_answered(only));
    rig.view(|view| {
        assert_eq!(view.query, phrase);
        let results = &view.answer.results;
        let count = match results.only {
            Some(Only::Span(span)) => results.counts[span],
            _ => results.counts.iter().sum(),
        };
        let has_mass = view.tiles.iter().any(|tile| tile.mass().is_some());
        assert!(!has_mass && view.tiles.len() == count, "{phrase}: hidden");

        let mut shown = Shown {
            kind: String::new(),
            time: String::new(),
            names: view.tiles.iter().map(|tile| tile.title.clone()).collect(),
        };
        shown.names.sort();
        for chip in view.understood_chips("en") {
            assert!(chip.is_in_force, "{phrase}: {}", chip.text);
            match chip.id {
                KIND_CHIP => shown.kind = chip.text,
                TIME_CHIP => shown.time = chip.text,
                id => panic!("{id}"),
            }
        }
        shown
    })
}

/// The number of rows for `day` that show something else than they say; each is printed.
fn count_wrong(rig: &mut FileRig, day: &str) -> usize {
    let mut wrong = 0;
    for line in lines(SCENARIOS).filter(|line| line[0] == day) {
        let [_, phrase, kind, time, names] = line[..] else {
            panic!("{line:?}")
        };
        let mut names: Vec<_> = names.split(" | ").map(String::from).collect();
        names.retain(|name| !name.is_empty());
        names.sort();
        let expected = Shown {
            kind: kind.into(),
            time: time.into(),
            names,
        };
        let shown = show(rig, phrase);
        if shown != expected {
            wrong += 1;
            println!("WRONG {day} {phrase:?}\n  expected {expected:?}\n  shown    {shown:?}");
        }
    }
    wrong
}

fn check(day: &str, date: (i64, i64, i64), cx: &mut TestAppContext) {
    let (year, month, day_of_month) = date;
    let today = days_from_civil(year, month, day_of_month);
    let mut rig = open(&format!("launcher-scenarios-{day}"), today, cx);
    let wrong = count_wrong(&mut rig, day);
    assert_eq!(rig.view(|view| view.answer.times.today()), today);
    assert_eq!(wrong, 0, "wrong rows, printed above");
}

#[gpui::test]
fn each_phrase_lists_its_files_late_in_a_month(cx: &mut TestAppContext) {
    check("A", (2099, 12, 24), cx);
}

#[gpui::test]
fn each_phrase_lists_its_files_early_in_a_month(cx: &mut TestAppContext) {
    check("B", (2100, 1, 3), cx);
}

#[test]
fn each_file_is_listed_by_a_phrase() {
    let listed: BTreeSet<_> = lines(SCENARIOS)
        .flat_map(|line| line[4].split(" | ").collect::<Vec<_>>())
        .collect();
    for file in lines(FILES) {
        let name = file[0].rsplit('/').next().unwrap();
        assert!(listed.contains(name), "{name}");
    }
}
