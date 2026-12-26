//! The section over a file search of its own: real files, both services on threads of their own.

use std::path::PathBuf;
use std::thread;

use toolcrab_core::calendar::{civil_from_days, date_text, days_from_civil, local_day};
use toolcrab_core::testing::TempDir;

use super::card::has_card;
use super::scenarios::local;
use super::searched::SEARCHED;
use super::*;
use crate::service::file_key;
use crate::service::files::find::{Between, MAX_HITS, MassKey, Only};
use crate::service::files::recent::Reason;
use crate::service::files::roots::FolderState;
use crate::service::files::search::{RecentFile, RecentFiles, tests as search_tests};
use crate::service::files::service::tests::{self as files_tests, FakeDisk};
use crate::service::launcher::tests::{FileCall, PATIENCE, START, World, wait_for};
use crate::ui::files::Part;

pub(super) struct FileRig {
    pub(super) rig: Rig,
    pub(super) files: Arc<Files>,
    search: Arc<FileSearch>,
    pub(super) disk: FakeDisk,
    pub(super) dir: TempDir,
}

impl Drop for FileRig {
    fn drop(&mut self) {
        search_tests::release(&self.search);
        self.search.stop();
        self.files.stop();
        self.disk.set(|world| {
            world.stuck_walks.clear();
            world.stuck_clock = false;
        });
        self.rig.system.set(|world| world.file_held = None);
    }
}

const REPORTS: [&str; 2] = ["Report one.txt", "Report two.txt"];
/// The section's size in a launcher window of 640 × 524 points.
const CENTRE: gpui::Size<Pixels> = size(px(616.0), px(500.0));
/// A good match of "report" and a weak one.
const FEW_APPS: [(&str, &str); 3] = [
    ("good", "Reports"),
    ("weak", "Red pepper port"),
    ("other", "Zed"),
];

fn settings(on: bool, folders: &[&Path]) -> Settings {
    let folders: Vec<String> = folders
        .iter()
        .map(|folder| folder.to_str().unwrap().into())
        .collect();
    let mut settings = Settings::default();
    settings.set_key(crate::ID, "files", on);
    settings.set_key(crate::ID, "folders", folders);
    settings
}

impl FileRig {
    /// The section with the folder `docs`, which holds `REPORTS`, chosen and the search `on`; no
    /// tile is held. A stuck folder is read once `stuck_walks` is emptied.
    pub(super) fn open(
        name: &str,
        apps: &[(&'static str, &'static str)],
        on: bool,
        stuck: bool,
        cx: &mut TestAppContext,
    ) -> Self {
        Self::open_as(name, apps, on, stuck, Presentation::Window, cx)
    }

    /// [`Self::open`] in the launcher window, as wide as the section is there.
    fn open_centre(name: &str, stuck: bool, cx: &mut TestAppContext) -> Self {
        let mut rig = Self::open_as(name, &FEW_APPS, true, stuck, Presentation::Centre, cx);
        rig.rig.window.simulate_resize(CENTRE);
        rig.redraw();
        assert_eq!(rig.view(|view| view.width.get()), f32::from(CENTRE.width));
        rig
    }

    pub(super) fn open_as(
        name: &str,
        apps: &[(&'static str, &'static str)],
        on: bool,
        stuck: bool,
        presentation: Presentation,
        cx: &mut TestAppContext,
    ) -> Self {
        Self::open_on(
            files_tests::quick_files,
            name,
            apps,
            on,
            stuck,
            presentation,
            cx,
        )
    }

    /// [`Self::open_as`] with the service that `files` makes.
    pub(super) fn open_on(
        files: fn(FakeDisk) -> Files,
        name: &str,
        apps: &[(&'static str, &'static str)],
        on: bool,
        stuck: bool,
        presentation: Presentation,
        cx: &mut TestAppContext,
    ) -> Self {
        cx.executor().allow_parking();
        let (disk, dir) = (FakeDisk::default(), TempDir::new(&format!("{name}-files")));
        if stuck {
            disk.set(|world| world.stuck_walks = vec!["docs"]);
        }
        let docs = dir.join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        for (file, date) in REPORTS.into_iter().zip([4_000_000_000, 3_999_999_999]) {
            // The newer goes first; in the future, as the later of the dates of creation and change
            // counts.
            let date = std::time::UNIX_EPOCH + Duration::from_secs(date);
            let file = std::fs::File::create(docs.join(file)).unwrap();
            file.set_modified(date).unwrap();
        }
        let files = Arc::new(files(disk.clone()));
        files.start();
        let settings = settings(on, &[&docs]);
        let system = FakeSystem::new(apps);
        let files_too = files.clone();
        let mut rig = Rig::open_with(name, system, files_too, settings, presentation, cx);
        let search = rig.window.read(|cx| rig.model.read(cx).file_search.clone());
        search.start();
        rig.work();
        rig.advance(OPEN_GUARD);
        let mut rig = Self {
            rig,
            files,
            search,
            disk,
            dir,
        };
        rig.apply();
        if on && !stuck {
            rig.wait("the folder is read", |rig| {
                rig.file_state() == FileState::Ready
            });
        }
        rig
    }

    /// Gives the services the settings and redraws, as the app does after a change.
    pub(super) fn apply(&mut self) {
        let files = self.files.clone();
        self.rig.window.update(|_, cx| {
            host::section::<crate::LauncherSettings>(cx, crate::ID).apply(&files);
            cx.refresh_windows();
        });
        self.rig.window.run_until_parked();
    }

    pub(super) fn set(&mut self, on: bool, folders: &[&Path]) {
        let settings = settings(on, folders);
        self.rig
            .window
            .update(|_, cx| cx.set_global(TestSettings(settings)));
        self.apply();
    }

    #[track_caller]
    pub(super) fn wait(&mut self, what: &str, done: impl Fn(&mut Self) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            self.rig.advance(toolcrab_ui::follow::UPDATE_GAP);
            self.rig.window.run_until_parked();
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out: {what}");
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// Lets the model take the last states of the folders and the section draw them.
    pub(super) fn settle(&mut self) {
        for _ in 0..3 {
            self.rig.advance(toolcrab_ui::follow::UPDATE_GAP);
            self.rig.window.run_until_parked();
        }
    }

    /// Waits until the disk was asked for all that the section asked for so far.
    #[track_caller]
    pub(super) fn settle_disk(&self) {
        files_tests::settle(&self.files);
    }

    /// Makes `name` in the chosen folder, newer than `REPORTS`, so it goes first.
    fn make_newest(&self, name: &str) {
        self.make_newer(name, 0);
    }

    /// As [`FileRig::make_newest`], `minutes` later: many files of one minute share a row.
    fn make_newer(&self, name: &str, minutes: u64) {
        self.make_at(name, 4_100_000_000 + 60 * minutes);
    }

    /// Makes `name` in the chosen folder, of `time` in seconds since 1970.
    fn make_at(&self, name: &str, time: u64) {
        let date = std::time::UNIX_EPOCH + Duration::from_secs(time);
        let file = std::fs::File::create(self.dir.join("docs").join(name)).unwrap();
        file.set_modified(date).unwrap();
    }

    /// Makes the last reading of every folder older than the age rule allows.
    fn age_folders(&self) {
        let fresh = crate::service::files::service::FRESH.as_secs();
        self.disk.set(|world| world.clock += fresh + 1);
    }

    pub(super) fn refresh_folders(&mut self) {
        let model = self.rig.model.clone();
        model.update(&mut self.rig.window, |model, _| model.refresh_folders());
    }

    fn newest(&mut self) -> u64 {
        self.view(|view| view.answer.newest)
    }

    #[track_caller]
    pub(super) fn wait_titles(&mut self, expected: &[&str]) {
        self.wait(&format!("{expected:?}"), |rig| rig.titles() == expected);
    }

    pub(super) fn view<R>(&mut self, read: impl FnOnce(&LauncherSection) -> R) -> R {
        self.rig.window.read(|cx| read(self.rig.view.read(cx)))
    }

    pub(super) fn file_state(&mut self) -> FileState {
        self.view(|view| view.file_state)
    }

    pub(super) fn titles(&mut self) -> Vec<String> {
        self.view(|view| view.tiles.iter().map(|tile| tile.title.clone()).collect())
    }

    fn selected(&mut self) -> String {
        self.view(|view| view.tiles[view.selected].title.clone())
    }

    /// Whether a click on the tile `title` would do nothing now.
    fn holds(&mut self, title: &str) -> bool {
        let now = self.rig.window.executor().now();
        self.view(|view| {
            let tile = view.tiles.iter().find(|tile| tile.title == title);
            view.guard.holds(&tile.expect("shown").key, now)
        })
    }

    /// Types `text` and waits until its answer is there, which the section takes for that of an
    /// older request until [`Self::let_through`].
    fn type_held_back(&mut self, text: &str) {
        let view = self.rig.view.clone();
        self.rig.window.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.search_for(text.into(), cx);
                view.answer.newest += 1;
            });
        });
        let search = self.search.clone();
        wait_for("the answer", || search.results().text == text);
        self.rig.window.run_until_parked();
    }

    fn let_through(&mut self) {
        let (view, model) = (self.rig.view.clone(), self.rig.model.clone());
        self.rig.window.update(|_, cx| {
            view.update(cx, |view, _| view.answer.newest -= 1);
            model.update(cx, |_, cx| cx.notify());
        });
        self.rig.window.run_until_parked();
    }

    /// Types "report" and waits until all is listed and nothing held for having come.
    #[track_caller]
    fn list_reports(&mut self) {
        self.rig.window.simulate_input("report");
        // The files of an earlier answer show at once; tiles that the new one moves are held.
        self.wait("the files", |rig| {
            let is_newest = rig.view(|view| view.answer.results.generation == view.answer.newest);
            is_newest && rig.titles().len() == ALL.len()
        });
        self.rig.advance(OPEN_GUARD);
    }

    /// Where the row of the file `name` is drawn, or its `part`: "-text", "-note", "-folder",
    /// "-cloud" or "-reveal".
    fn drawn(&mut self, name: &str, part: &str) -> Option<Bounds<Pixels>> {
        let id = self.view(|view| {
            let tile = view.tiles.iter().find(|tile| tile.title == name);
            format!("launcher-Files-{}{part}", tile.expect("listed").key)
        });
        self.rig.window.debug_bounds(id.leak())
    }

    fn click_at(&mut self, at: Point<Pixels>) {
        self.rig.click(at.x.into(), at.y.into());
    }

    /// Clicks the row of the file `name`.
    pub(super) fn click_file(&mut self, name: &str) {
        let row = self.drawn(name, "").expect("drawn");
        self.click_at(row.center());
    }

    /// Clicks "Show in folder" of the file `name`.
    fn click_reveal(&mut self, name: &str) {
        let button = self.drawn(name, "-reveal").expect("drawn");
        self.click_at(button.center());
    }

    /// One key-down of Enter with the platform's secondary modifier, without its release.
    fn reveal_down(&mut self, is_held: bool) {
        let modifiers = self.rig.window.read(Modifiers::secondary_key);
        self.rig.window.simulate_event(KeyDownEvent {
            keystroke: Keystroke {
                modifiers,
                key: "enter".into(),
                ..Default::default()
            },
            is_held,
            prefer_character_input: false,
        });
        self.rig.work();
    }

    /// Selects the tile `title`, which must stand under the selected one.
    fn select(&mut self, title: &str) {
        for _ in 0..ALL.len() {
            if self.selected() == title {
                return;
            }
            self.rig.keys("down");
        }
        panic!("not reached");
    }

    /// The files the system was asked to look at, open or show (`kind`) so far.
    pub(super) fn called(&self, kind: FileCall) -> Vec<String> {
        let mut calls = self.rig.system.get(|world| world.file_calls.clone());
        calls.retain(|(call, _)| *call == kind);
        let docs = self.dir.join("docs");
        let named = |path: PathBuf| path.strip_prefix(&docs).unwrap().to_str().unwrap().into();
        calls.into_iter().map(|(_, path)| named(path)).collect()
    }

    /// Begins to open `name` on a disk that does not answer, and lists the files again.
    #[track_caller]
    fn open_on_slow_disk(&mut self, name: &str) {
        self.rig
            .system
            .set(|world| world.file_held = Some(FileCall::Look));
        self.list_reports();
        self.click_file(name);
        self.wait("the look at the file", |rig| {
            !rig.called(FileCall::Look).is_empty()
        });
        self.list_reports();
    }

    /// Lets the disk answer after `change`.
    fn answer(&mut self, change: impl FnOnce(&mut World)) {
        self.rig.system.set(|world| {
            change(world);
            world.file_held = None;
        });
    }

    /// Whether a tile is held because its opening has not ended.
    pub(super) fn is_opening(&mut self) -> bool {
        self.view(|view| !format!("{:?}", view.guard).contains("pending: []"))
    }

    fn failure(&mut self) -> Option<(Ran, String, u64)> {
        let failed = self.rig.failed()?;
        Some((failed.ran, failed.title, failed.number))
    }
}

/// What "report" lists with `FEW_APPS`.
const ALL: [&str; 4] = ["Reports", REPORTS[0], REPORTS[1], "Red pepper port"];

#[gpui::test]
fn typing_shows_the_files_between_the_good_and_the_weak_matches(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-type", &FEW_APPS, true, false, cx);
    rig.rig.window.simulate_input("report");
    let all = ["Reports", REPORTS[0], REPORTS[1], "Red pepper port"];
    rig.wait_titles(&all);
    let rows = rig.view(|view| view.rows.keys().to_vec());
    let expected = [
        Row::Tiles(0..1),
        Row::Heading(Group::Files),
        Row::Strip,
        Row::FileHeading(FileHeading::Best),
        Row::File(1),
    ];
    assert_eq!(rows[..5], expected);
    assert_eq!(rows[6..], [Row::File(2), Row::Tiles(3..4)]);
    rig.rig.click_chip(Filter::Files);
    assert_eq!(rig.titles(), REPORTS, "at once: these files match too");
    rig.rig.click_chip(Filter::Apps);
    assert_eq!(rig.titles(), ["Reports", "Red pepper port"]);
}

#[gpui::test]
fn a_text_that_stops_asking_shows_no_file(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-short", &FEW_APPS, true, false, cx);
    rig.rig.window.simulate_input("report");
    rig.wait("the files", |rig| rig.titles().len() == 4);
    rig.rig
        .keys("backspace backspace backspace backspace backspace");
    let (typed, _, keys) = rig.rig.state();
    assert_eq!(typed, "r");
    assert!(!keys.is_empty() && keys.iter().all(|key| !key.starts_with("file:")));
}

#[gpui::test]
fn only_the_answer_to_the_newest_request_is_shown(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-late", &FEW_APPS, true, false, cx);
    rig.type_held_back("report");
    assert_eq!(rig.titles(), ["Reports", "Red pepper port"]);
    rig.let_through();
    let all = ["Reports", REPORTS[0], REPORTS[1], "Red pepper port"];
    assert_eq!(rig.titles(), all);
}

#[gpui::test]
fn while_the_answer_is_owed_old_files_stay_and_nothing_says_no_match(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-owed", &FEW_APPS, true, false, cx);
    rig.rig.click_chip(Filter::Files);
    rig.rig.window.simulate_input("report");
    rig.wait_titles(&REPORTS);
    // From now on no answer comes; that of the stop is not for this section.
    rig.search.stop();
    rig.rig.window.simulate_input(" tw");
    assert_eq!(rig.titles(), [REPORTS[1]]);
    rig.rig.window.simulate_input("zzz");
    assert!(rig.titles().is_empty());
    assert_eq!(rig.rig.line(), None);
    assert_eq!(rig.bounds(SEARCHED), None);
    rig.search.start();
    rig.rig.window.simulate_input("z");
    let no_match = Some(StateLine::NoMatch(Filter::Files));
    rig.wait("the answer without a file", |rig| {
        rig.rig.line() == no_match
    });
}

#[gpui::test]
fn an_answer_holds_its_files_and_leaves_the_selected_app_ready(cx: &mut TestAppContext) {
    let apps = [
        ("a", "Report A"),
        ("b", "Report B"),
        ("weak", FEW_APPS[1].1),
    ];
    let mut rig = FileRig::open("launcher-files-hold", &apps, true, false, cx);
    rig.type_held_back("report");
    rig.rig.keys("right");
    assert_eq!(rig.selected(), "Report B");
    rig.let_through();
    assert_eq!(rig.titles().len(), 5);
    assert_eq!(rig.selected(), "Report B");
    assert!(REPORTS.iter().all(|file| rig.holds(file)));
    assert!(rig.holds("Red pepper port"), "it moved under the files");
    rig.rig.advance(OPEN_GUARD);
    assert!(!rig.holds(REPORTS[0]) && !rig.holds("Red pepper port"));
}

#[gpui::test]
fn the_selected_app_opens_right_after_an_answer(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-open", &FEW_APPS, true, false, cx);
    rig.type_held_back("report");
    rig.let_through();
    assert_eq!(rig.titles().len(), 4);
    rig.rig.keys("enter");
    assert_eq!(rig.rig.launched(), ["good"]);
}

#[gpui::test]
fn an_answer_does_not_scroll(cx: &mut TestAppContext) {
    let apps: Vec<(&'static str, &'static str)> = (10..50)
        .map(|n| {
            let (key, title) = (format!("app{n}"), format!("Report {n}"));
            (&*key.leak(), &*title.leak())
        })
        .collect();
    let mut rig = FileRig::open("launcher-files-scroll", &apps, true, false, cx);
    rig.type_held_back("report");
    rig.rig.keys("down down down down down down down down");
    let selected = rig.selected();
    let id = rig.view(|view| {
        let tile = &view.tiles[view.selected];
        format!("launcher-{:?}-{}", tile.group, tile.key)
    });
    let id: &'static str = id.leak();
    let before = rig.rig.window.debug_bounds(id).expect("in view");
    rig.let_through();
    assert!(rig.titles().iter().any(|title| title == REPORTS[0]));
    assert_eq!(rig.selected(), selected);
    assert_eq!(rig.rig.window.debug_bounds(id), Some(before));
}

#[gpui::test]
fn the_lines_and_the_placeholder_follow_the_settings(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-off", &FEW_APPS, false, false, cx);
    let docs = rig.dir.join("docs");
    let placeholder = |rig: &mut FileRig| rig.view(|view| view.placeholder.clone());
    let without = "Search apps and actions";
    assert_eq!(placeholder(&mut rig), without);
    rig.set(true, &[]);
    assert_eq!(placeholder(&mut rig), without);
    rig.set(true, &[&docs]);
    assert_eq!(placeholder(&mut rig), "Search apps, actions and files");
    rig.set(false, &[&docs]);
    assert_eq!(placeholder(&mut rig), without);

    rig.rig.click_chip(Filter::Files);
    assert_eq!(rig.rig.line(), Some(StateLine::FilesOff));
    rig.rig.window.simulate_input("report");
    assert_eq!(rig.rig.line(), Some(StateLine::FilesOff));
    rig.set(true, &[]);
    assert_eq!(rig.rig.line(), None);
    assert!(has_card(&mut rig.rig));
    rig.set(true, &[&docs]);
    rig.wait_titles(&REPORTS);
    // The files may be listed just before the section takes the end of the first reading.
    rig.wait("the end of the reading", |rig| rig.rig.line().is_none());
    assert!(!has_card(&mut rig.rig));
    rig.set(true, &[]);
    assert_eq!(
        rig.titles(),
        REPORTS,
        "the shown files stay until the next letter"
    );
    rig.rig.window.simulate_input("s");
    rig.wait("the card instead of the files", |rig| {
        has_card(&mut rig.rig)
    });
    assert_eq!(rig.rig.line(), None);
}

#[gpui::test]
fn a_folder_that_was_away_between_two_looks_shows_its_files_again(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-away", &FEW_APPS, true, false, cx);
    let docs = rig.dir.join("docs");
    rig.rig.click_chip(Filter::Files);
    rig.settle();
    // The model looks at the end of this reading, so it looks again only after `UPDATE_GAP`.
    rig.files.refresh();
    rig.settle_disk();
    rig.rig.window.run_until_parked();
    rig.disk.set(|world| world.stuck_walks = vec!["docs"]);
    rig.set(false, &[&docs]);
    rig.rig.window.simulate_input("report");
    rig.set(true, &[&docs]);
    wait_for("the answer without files", || {
        rig.rig.window.run_until_parked();
        rig.view(|view| {
            view.answer.newest > 0 && view.answer.results.generation == view.answer.newest
        })
    });
    assert!(rig.titles().is_empty());
    rig.disk.set(|world| world.stuck_walks.clear());
    rig.settle_disk();
    rig.wait_titles(&REPORTS);
}

#[gpui::test]
fn the_first_reading_shows_its_line_and_then_the_files(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-reading", &FEW_APPS, true, true, cx);
    rig.rig.click_chip(Filter::Files);
    rig.rig.window.simulate_input("report");
    let reading = Some(StateLine::ReadingFolders);
    rig.wait("the reading", |rig| rig.rig.line() == reading);
    rig.disk.set(|world| world.stuck_walks.clear());
    rig.wait_titles(&REPORTS);
    rig.wait("the end of the reading", |rig| rig.rig.line().is_none());
}

#[gpui::test]
fn each_folder_is_searched_as_soon_as_its_first_reading_ends(cx: &mut TestAppContext) {
    use FolderState::{NotConnected, Reading, Ready, Waiting};
    let mut rig = FileRig::open("launcher-files-in-turn", &FEW_APPS, false, false, cx);
    let folders = ["small", "middle", "large"].map(|name| rig.dir.join(name));
    for (folder, file) in folders.iter().zip(["Notes.txt", "Report.pdf", "Plan.txt"]) {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join(file), "").unwrap();
    }
    let wait_states = |rig: &mut FileRig, expected: [FolderState; 3]| {
        rig.wait(&format!("{expected:?}"), |rig| {
            rig.rig.window.read(|cx| {
                let folders = rig.rig.model.read(cx).folders().iter();
                folders.map(|status| &status.state).eq(&expected)
            })
        });
        rig.settle();
    };
    let reading = Some(StateLine::ReadingFolders);
    // Long after the date of the files: none of them is offered while the text is blank.
    rig.set_days(0);
    rig.disk
        .set(|world| world.stuck_walks = vec!["middle", "large"]);
    rig.rig.click_chip(Filter::Files);
    rig.set(true, &folders.each_ref().map(PathBuf::as_path));
    wait_states(&mut rig, [Ready, Reading, Waiting]);
    assert_eq!(rig.rig.line(), Some(StateLine::TypeForFiles));
    rig.rig.window.simulate_input("report");
    rig.wait("the answer of the first folder", |rig| {
        rig.view(|view| view.answer.results.generation == view.answer.newest)
    });
    assert!(rig.titles().is_empty());
    assert_eq!(rig.rig.line(), reading);

    let newest = rig.newest();
    rig.disk.set(|world| world.stuck_walks = vec!["large"]);
    rig.wait_titles(&["Report.pdf"]);
    assert!(rig.holds("Report.pdf"), "it came by itself");
    rig.rig.advance(OPEN_GUARD);
    assert!(!rig.holds("Report.pdf"));
    wait_states(&mut rig, [Ready, Ready, Reading]);
    assert_eq!(rig.newest(), newest + 1, "asked once");
    assert_eq!(rig.rig.line(), reading, "more may come");

    rig.rig.window.simulate_input("zzz");
    rig.wait("the answer without a file", |rig| {
        rig.view(|view| view.answer.results.generation == view.answer.newest)
    });
    assert_eq!(rig.rig.line(), reading);
    // The last folder goes while it is read, so its reading ends without a file.
    std::fs::remove_dir_all(&folders[2]).unwrap();
    rig.disk.set(|world| world.stuck_walks.clear());
    wait_states(&mut rig, [Ready, Ready, NotConnected]);
    let no_match = Some(StateLine::NoMatch(Filter::Files));
    rig.wait("the last line", |rig| rig.rig.line() == no_match);

    let late = rig.dir.join("late");
    std::fs::create_dir_all(&late).unwrap();
    rig.disk.set(|world| world.stuck_walks = vec!["late"]);
    rig.set(true, &[&folders[0], &late]);
    rig.wait("the line of a folder added later", |rig| {
        rig.rig.line() == reading
    });
}

const LINE: &str = "launcher-state";
/// The app "Zed" of `FEW_APPS` for a text it matches well.
const ZED: &str = "launcher-Matches-other";

impl FileRig {
    /// Chooses the folder `late` too, whose first reading then stands still.
    pub(super) fn add_stuck_folder(&mut self) {
        let [docs, late] = ["docs", "late"].map(|name| self.dir.join(name));
        std::fs::create_dir_all(&late).unwrap();
        self.disk.set(|world| world.stuck_walks = vec!["late"]);
        self.set(true, &[&docs, &late]);
        self.wait("the walk of the new folder stands still", |rig| {
            rig.disk.get(|world| world.standing == ["late"])
        });
        self.settle();
    }
}

#[gpui::test]
fn under_all_the_first_reading_is_told_until_a_file_shows_and_moves_no_app(
    cx: &mut TestAppContext,
) {
    let mut rig = FileRig::open("launcher-files-reading-all", &FEW_APPS, true, false, cx);
    rig.rig.window.simulate_resize(CENTRE);
    let reading = Some(StateLine::ReadingFolders);
    rig.add_stuck_folder();
    assert_eq!(rig.rig.line(), None, "a blank field");
    rig.rig.window.simulate_input("z");
    rig.settle();
    assert_eq!(rig.rig.line(), None, "one letter asks for no file");
    let place = rig.bounds(ZED).expect("drawn");

    rig.rig.window.simulate_input("ed");
    rig.wait("the answer", |rig| rig.is_answered_now());
    assert_eq!(
        (rig.titles(), rig.rig.line()),
        (vec!["Zed".into()], reading)
    );
    assert_eq!(rig.bounds(ZED), Some(place), "the line came");
    assert!(rig.bounds(LINE).expect("drawn").top() >= place.bottom());

    rig.make_newest("zed notes.txt");
    rig.refresh_folders();
    let both = ["Zed", "zed notes.txt"];
    rig.disk.set(|world| world.stuck_walks.clear());
    rig.wait_titles(&both);
    assert_eq!(rig.rig.line(), None);
    assert_eq!(rig.bounds(ZED), Some(place), "a file came");
}

#[gpui::test]
fn under_all_a_listed_file_ends_the_line_while_other_folders_are_read(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-reading-turn", &FEW_APPS, true, false, cx);
    let reading = Some(StateLine::ReadingFolders);
    rig.add_stuck_folder();
    rig.rig.window.simulate_input("report");
    rig.wait("the files", |rig| rig.titles().len() == 4);
    assert_eq!(rig.rig.line(), None, "files are listed");
    rig.rig.click_chip(Filter::Files);
    assert_eq!((rig.titles().len(), rig.rig.line()), (2, reading));
    for filter in [Filter::Apps, Filter::Actions] {
        rig.rig.click_chip(filter);
        assert_ne!(rig.rig.line(), reading, "{filter:?}");
    }

    rig.rig.click_chip(Filter::All);
    rig.rig.window.simulate_input("zzz");
    assert!(rig.titles().is_empty());
    assert_eq!(rig.rig.line(), reading, "also before the answer");
    rig.wait("the answer", |rig| rig.is_answered_now());
    assert_eq!(rig.rig.line(), reading);
    rig.disk.set(|world| world.stuck_walks.clear());
    let no_match = Some(StateLine::NoMatch(Filter::All));
    rig.wait("the last line", |rig| rig.rig.line() == no_match);
}

#[gpui::test]
fn under_all_the_line_goes_when_the_reading_ends_without_a_file(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-reading-none", &FEW_APPS, true, true, cx);
    let reading = Some(StateLine::ReadingFolders);
    rig.rig.window.simulate_input("zed");
    rig.wait("the reading", |rig| rig.rig.line() == reading);
    let place = rig.bounds(ZED).expect("drawn");
    rig.disk.set(|world| world.stuck_walks.clear());
    rig.wait("the end of the reading", |rig| rig.rig.line().is_none());
    assert_eq!(rig.titles(), ["Zed"]);
    assert_eq!(rig.bounds(ZED), Some(place));
}

#[gpui::test]
fn another_reading_of_a_folder_that_was_read_has_no_line(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_slow("launcher-files-reading-again", cx);
    rig.pass_some_time();
    rig.disk.set(|world| world.stuck_walks = vec!["docs"]);
    rig.rig.window.simulate_input("zed");
    rig.wait_standing();
    rig.settle();
    assert_eq!((rig.titles(), rig.rig.line()), (vec!["Zed".into()], None));
    rig.rig.keys("backspace backspace backspace");
    rig.rig.window.simulate_input("report");
    rig.rig.click_chip(Filter::Files);
    rig.wait_titles(&REPORTS);
    assert_eq!(rig.rig.line(), None, "under files");
    rig.wait_standing();

    rig.disk.set(|world| world.stuck_walks.clear());
    rig.settle_disk();
    rig.disk.set(|world| world.stuck_walks = vec!["docs"]);
    rig.refresh_folders();
    rig.wait("the reading the user asked for", |rig| {
        rig.rig.window.read(|cx| {
            let folders = rig.rig.model.read(cx).folders();
            folders[0].state == FolderState::Reading
        })
    });
    rig.settle();
    assert_eq!(rig.titles(), REPORTS);
    assert_eq!(rig.rig.line(), None, "a refresh");
}

#[gpui::test]
fn the_section_is_as_high_as_its_rows_with_the_line_of_the_reading(cx: &mut TestAppContext) {
    for (shown, width) in [(Presentation::Window, 308.0), (Presentation::Centre, 616.0)] {
        let name = format!("launcher-files-reading-height-{width}");
        let mut rig = FileRig::open_as(&name, &FEW_APPS, true, false, shown, cx);
        rig.rig.window.simulate_resize(size(px(width), px(900.0)));
        rig.add_stuck_folder();
        for (filter, text, count) in [
            (Filter::All, "zed", 1),
            (Filter::All, "zzz", 0),
            (Filter::All, "pdf walrus", 0),
            (Filter::Files, "report", 2),
            (Filter::Files, "zzz", 0),
        ] {
            let at = format!("{filter:?} {text} at {width}");
            rig.rig.click_chip(filter);
            rig.rig.window.simulate_input(text);
            rig.wait("the answer", |rig| rig.is_answered_now());
            rig.redraw();
            assert_eq!(rig.titles().len(), count, "{at}");
            assert_eq!(rig.rig.line(), Some(StateLine::ReadingFolders), "{at}");
            let height = rig.view(|view| view.height());
            let line = rig.bounds(LINE).expect("drawn");
            assert_eq!(line.bottom(), px(height), "{at}");
            assert_eq!(line.size.height, px(tokens::EMPTY_STATE_HEIGHT), "{at}");
            if text == "pdf walrus" {
                let line = Row::State(StateLine::ReadingFolders);
                let expected = [Row::Heading(Group::Files), Row::Understood, line];
                assert_eq!(rig.file_rows(), expected, "{at}");
            }
            rig.rig.keys(&vec!["backspace"; text.len()].join(" "));
        }
    }
}

#[gpui::test]
fn a_new_file_shows_held_when_the_reading_the_user_asked_for_ends(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-refresh", &FEW_APPS, true, false, cx);
    rig.rig.click_chip(Filter::Files);
    rig.rig.window.simulate_input("report");
    rig.wait_titles(&REPORTS);
    rig.rig.advance(OPEN_GUARD);
    rig.make_newest("Report new.txt");
    rig.disk.set(|world| world.stuck_walks = vec!["docs"]);
    let newest = rig.newest();
    rig.refresh_folders();
    rig.wait("the reading", |rig| {
        rig.rig.window.read(|cx| {
            let folders = rig.rig.model.read(cx).folders();
            folders[0].state == FolderState::Reading
        })
    });
    rig.settle();
    assert_eq!(rig.titles(), REPORTS);
    assert_eq!(rig.newest(), newest, "not asked while it is read");

    rig.disk.set(|world| world.stuck_walks.clear());
    rig.wait_titles(&["Report new.txt", REPORTS[0], REPORTS[1]]);
    assert_eq!(rig.newest(), newest + 1, "asked once");
    assert_eq!(rig.selected(), "Report new.txt");
    rig.rig.keys("enter");
    assert!(rig.called(FileCall::Look).is_empty(), "not seen yet");
    rig.rig.advance(OPEN_GUARD);
    rig.rig.keys("enter");
    rig.wait("the new file opens", |rig| {
        rig.called(FileCall::Open) == ["Report new.txt"]
    });
}

impl FileRig {
    /// Where the refresh button is drawn, and whether with the look of a reading.
    fn refresh_button(&mut self) -> Option<(Bounds<Pixels>, bool)> {
        let mut drawn = |id| self.rig.window.debug_bounds(id);
        let (idle, reading) = (drawn("launcher-refresh"), drawn("launcher-refresh-reading"));
        assert!(idle.is_none() || reading.is_none());
        idle.map(|at| (at, false)).or(reading.map(|at| (at, true)))
    }

    /// Whether the drawn refresh button has the look of a reading.
    #[track_caller]
    fn looks_reading(&mut self) -> bool {
        self.refresh_button().expect("drawn").1
    }

    #[track_caller]
    fn click_refresh(&mut self) {
        let (at, _) = self.refresh_button().expect("drawn");
        self.click_at(at.center());
    }

    /// The walks begun so far.
    fn walks(&self) -> usize {
        self.disk.get(|world| world.walks.len())
    }

    /// Lists `REPORTS` under the chip `Files`, with nothing held and no reading left.
    #[track_caller]
    fn list_under_files(&mut self) {
        self.rig.click_chip(Filter::Files);
        self.rig.window.simulate_input("report");
        self.wait_titles(&REPORTS);
        self.settle();
        self.rig.advance(OPEN_GUARD);
    }
}

#[gpui::test]
fn the_refresh_button_shows_only_under_files_with_folders(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-button", &FEW_APPS, true, false, cx);
    let docs = rig.dir.join("docs");
    for filter in Filter::ALL {
        rig.rig.click_chip(filter);
        let expected = filter == Filter::Files;
        assert_eq!(rig.refresh_button().is_some(), expected, "{filter:?}");
    }
    rig.rig.click_chip(Filter::Files);
    for (on, folders, state) in [
        (false, &[docs.as_path()][..], FileState::Off),
        (true, &[], FileState::NoFolders),
    ] {
        rig.set(on, folders);
        assert_eq!(rig.file_state(), state);
        assert!(rig.refresh_button().is_none(), "{state:?}");
    }
    rig.rig
        .window
        .update(|_, cx| cx.set_global(TestSettings(Settings::default())));
    rig.apply();
    assert_eq!(rig.file_state(), FileState::NotSetUp);
    assert!(rig.refresh_button().is_none(), "the card offers folders");
    // Else the model never sees that the folder was gone, so it stays one that was read.
    rig.settle();
    rig.disk.set(|world| world.stuck_walks = vec!["docs"]);
    rig.set(true, &[&docs]);
    rig.wait("the reading", |rig| rig.file_state() == FileState::Reading);
    assert!(rig.looks_reading(), "the first reading too");
}

#[gpui::test]
fn a_click_on_refresh_reads_once_and_the_new_file_shows(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-refresh-click", &FEW_APPS, true, false, cx);
    rig.list_under_files();
    assert!(!rig.looks_reading());
    rig.make_newest("Report new.txt");
    rig.disk.set(|world| world.stuck_walks = vec!["docs"]);
    let walks = rig.walks();
    rig.click_refresh();
    assert!(rig.looks_reading(), "at once");
    assert_eq!(rig.rig.line(), None, "no line tells of it");
    rig.wait("the walk", |rig| rig.walks() == walks + 1);
    rig.settle();
    assert!(rig.looks_reading());
    rig.rig.keys("tab");
    assert!(!rig.rig.field_focused());
    rig.click_refresh();
    assert!(rig.rig.field_focused(), "as after any click");
    rig.settle();
    assert!(rig.looks_reading());
    assert_eq!(rig.titles(), REPORTS);

    rig.disk.set(|world| world.stuck_walks.clear());
    rig.wait_titles(&["Report new.txt", REPORTS[0], REPORTS[1]]);
    rig.settle();
    assert!(!rig.looks_reading());
    assert_eq!(rig.walks(), walks + 1, "the second click started nothing");
}

#[gpui::test]
fn a_refresh_shows_at_once_and_a_late_second_one_starts_nothing(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-stale", &FEW_APPS, true, false, cx);
    rig.list_under_files();
    // The model has just looked, so it looks again only after `UPDATE_GAP`.
    rig.refresh_folders();
    rig.wait("the end", |rig| !rig.looks_reading());
    rig.disk.set(|world| world.stuck_walks = vec!["docs"]);
    let walks = rig.walks();
    let view = rig.rig.view.clone();
    rig.rig.window.update(|_, cx| {
        view.update(cx, |view, cx| view.refresh(cx));
    });
    rig.rig.window.run_until_parked();
    assert!(rig.looks_reading(), "at once");
    rig.wait("the walk", |rig| rig.walks() == walks + 1);
    rig.rig.window.update(|_, cx| {
        view.update(cx, |view, cx| view.refresh(cx));
    });
    rig.disk.set(|world| world.stuck_walks.clear());
    rig.wait("the end", |rig| !rig.looks_reading());
    rig.settle();
    assert_eq!(rig.walks(), walks + 1);
}

#[gpui::test]
fn enter_and_space_on_refresh_read_once_and_open_nothing(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-keys", &FEW_APPS, true, false, cx);
    rig.list_under_files();
    rig.rig.keys("down");
    assert_eq!(rig.selected(), REPORTS[1]);
    let mut walks = rig.walks();
    // The clear button of the field is no tab stop; the four chips are.
    rig.rig.keys("tab tab tab tab tab");
    for key in ["enter", "space"] {
        rig.disk.set(|world| world.stuck_walks = vec!["docs"]);
        rig.rig.keys(key);
        assert!(rig.looks_reading(), "{key}");
        walks += 1;
        rig.wait("the walk", |rig| rig.walks() == walks);
        rig.rig.keys(key);
        rig.settle();
        assert!(rig.looks_reading(), "{key}");
        rig.disk.set(|world| world.stuck_walks.clear());
        rig.wait("the end", |rig| !rig.looks_reading());
        rig.settle();
        assert_eq!(rig.walks(), walks, "{key}: one reading");
        assert!(!rig.rig.field_focused(), "{key}");
    }
    assert!(rig.called(FileCall::Look).is_empty());
    assert!(rig.rig.launched().is_empty() && rig.rig.ran().is_empty());
    assert_eq!(rig.rig.filter(), Filter::Files);
    assert_eq!(rig.titles(), REPORTS);
    // The focus is still on the button: the chip before it is one step back.
    rig.rig.keys("shift-tab shift-tab enter");
    assert_eq!(rig.rig.filter(), Filter::Actions);
}

#[gpui::test]
fn refresh_has_its_place_in_the_chip_rows_and_moves_no_chip(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-chips", &FEW_APPS, true, false, cx);
    rig.list_under_files();
    let chips = |rig: &mut FileRig| Filter::ALL.map(|filter| rig.rig.chip(filter));
    let mut own_row = 0;
    for language in i18n::LANGUAGES {
        for width in [308.0, 356.0] {
            let at = format!("{} at {width}", language.code);
            let own = ShownLocale(language.code);
            rig.rig.window.update(|_, cx| cx.set_global(own));
            rig.rig.click_chip(Filter::All);
            rig.rig.fit(width);
            let before = chips(&mut rig);
            rig.rig.click_chip(Filter::Files);
            rig.wait_titles(&REPORTS);
            rig.rig.fit(width);
            assert_eq!(chips(&mut rig), before, "{at}");

            let (button, _) = rig.refresh_button().expect("drawn");
            let side = px(logic::CHIP_HEIGHT);
            assert_eq!(button.size, size(side, side), "{at}");
            assert!(button.right() <= px(width), "{at}");
            let last = before[before.len() - 1];
            let beside = button.top() == last.top() && button.left() > last.right();
            let below = button.top() == last.bottom() + px(tokens::GAP) && button.left() == px(0.0);
            assert!(beside || below, "{at}: {last:?}, {button:?}");
            own_row += usize::from(below);

            let mut tops = before.map(|chip| chip.top()).to_vec();
            tops.push(button.top());
            tops.dedup();
            let counted = rig.view(|view| view.chip_rows);
            assert_eq!(tops.len(), counted, "{at}: drawn and counted");
            let first = rig.drawn(REPORTS[0], "").expect("drawn");
            let headings = rig.view(|view| {
                let is_heading = |row: &&Row| matches!(row, Row::Heading(_) | Row::FileHeading(_));
                view.rows.keys().iter().take(1).filter(is_heading).count()
            });
            let strip = logic::STRIP_HEIGHT + tokens::GAP;
            let above = tokens::GAP + strip + headings as f32 * logic::HEADING_HEIGHT;
            assert_eq!(first.top(), button.bottom() + px(above), "{at}");
            let end = rig.drawn(REPORTS[1], "").expect("drawn").bottom();
            assert_eq!(end, px(rig.rig.height()), "{at}: neither cut nor spare");
        }
    }
    assert!(own_row > 0, "the button wraps somewhere");
}

#[gpui::test]
fn a_reading_that_ended_before_it_was_seen_shows_the_new_file_too(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-quick", &FEW_APPS, true, false, cx);
    rig.rig.click_chip(Filter::Files);
    rig.rig.window.simulate_input("report");
    rig.wait_titles(&REPORTS);
    rig.settle();
    rig.make_newest("Report new.txt");
    rig.refresh_folders();
    // The model takes nothing meanwhile.
    let files = rig.files.clone();
    wait_for("the folder is read again", || {
        let read = &files.folders()[0];
        read.state == FolderState::Ready && read.entries == 3
    });
    rig.wait_titles(&["Report new.txt", REPORTS[0], REPORTS[1]]);
}

#[gpui::test]
fn a_section_that_is_not_drawn_asks_nothing_when_a_reading_ends(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-hidden", &FEW_APPS, true, false, cx);
    rig.rig.window.simulate_input("report");
    rig.wait("the files", |rig| rig.titles().len() == ALL.len());
    let readings = |rig: &mut FileRig| rig.rig.window.read(|cx| rig.rig.model.read(cx).readings);
    for (drawn, asked) in [(false, 0), (true, 1)] {
        rig.rig.surface.update(&mut rig.rig.window, |surface, cx| {
            surface.shown = drawn;
            cx.notify();
        });
        rig.settle();
        // Being drawn anew reads the quick folder again, and the section asks for what that found.
        rig.settle_disk();
        rig.settle();
        let (newest, before) = (rig.newest(), readings(&mut rig));
        rig.refresh_folders();
        rig.wait("the reading ended", |rig| readings(rig) == before + 1);
        rig.settle();
        assert_eq!(rig.newest(), newest + asked, "drawn: {drawn}");
    }
}

#[gpui::test]
fn each_opening_reads_a_quick_folder_again_and_none_without_the_search(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-reopen", &FEW_APPS, true, false, cx);
    let docs = rig.dir.join("docs");
    let walks = |rig: &FileRig| rig.disk.get(|world| world.walks.len());
    let calls = |rig: &FileRig| rig.disk.get(|world| (world.looks, world.plans));
    for opening in ["the first opening", "the next one"] {
        let before = walks(&rig);
        rig.rig.reopen();
        rig.wait(opening, |rig| walks(rig) == before + 1);
        rig.settle();
        assert_eq!(rig.file_state(), FileState::Ready);
    }
    let off = settings(false, &[&docs]);
    for (state, settings) in [
        (FileState::Off, off),
        (FileState::NotSetUp, Settings::default()),
    ] {
        rig.rig
            .window
            .update(|_, cx| cx.set_global(TestSettings(settings)));
        rig.apply();
        assert_eq!(rig.file_state(), state);
        let before = (walks(&rig), calls(&rig));
        rig.rig.reopen();
        rig.settle_disk();
        rig.settle();
        assert_eq!((walks(&rig), calls(&rig)), before, "{state:?}");
    }
}

impl FileRig {
    /// The section with a folder that counts as slow to read, on a disk of its own.
    fn open_slow(name: &str, cx: &mut TestAppContext) -> Self {
        let window = Presentation::Window;
        Self::open_on(
            files_tests::slow_files,
            name,
            &FEW_APPS,
            true,
            false,
            window,
            cx,
        )
    }

    /// Lets more time pass than after which a folder counts as read just now, and less than after
    /// which an opening reads it.
    fn pass_some_time(&self) {
        let time = crate::service::files::service::JUST_READ.as_secs() + 1;
        self.disk.set(|world| world.clock += time);
    }

    #[track_caller]
    fn wait_standing(&mut self) {
        self.wait("the walk stands still", |rig| {
            rig.disk.get(|world| world.standing == ["docs"])
        });
    }

    pub(super) fn is_answered_now(&mut self) -> bool {
        self.view(|view| view.answer.is_for(&view.asked.name))
    }
}

#[gpui::test]
fn a_file_that_a_quiet_reading_finds_is_listed_without_another_key(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-index", &FEW_APPS, true, false, cx);
    rig.make_newest("contract.pdf");
    rig.disk.set(|world| world.stuck_walks = vec!["docs"]);
    rig.rig.reopen();
    rig.wait_standing();
    rig.rig.click_chip(Filter::Files);
    rig.rig.window.simulate_input("contract");
    rig.wait("the answer", |rig| rig.is_answered_now());
    assert!(rig.titles().is_empty());
    assert_eq!(rig.file_state(), FileState::Ready, "nothing shows of it");
    let newest = rig.newest();

    rig.disk.set(|world| world.stuck_walks.clear());
    rig.wait_titles(&["contract.pdf"]);
    assert_eq!(rig.newest(), newest + 1, "asked once");
    assert!(rig.holds("contract.pdf"), "it came by itself");
    assert_eq!(rig.rig.line(), None);
}

#[gpui::test]
fn two_drawn_sections_with_other_texts_both_get_their_files(cx: &mut TestAppContext) {
    // The opening of the second window reads no slow folder, so it brings no index of its own.
    let mut rig = FileRig::open_slow("launcher-files-overtaken", cx);
    rig.make_newest("contract.pdf");
    rig.refresh_folders();
    rig.settle_disk();
    rig.settle();
    rig.list_under_files();
    let (surface, window) = rig.open_window_too();
    let other = window.read(|cx| surface.read(cx).section.clone());
    rig.rig.window.update(|_, cx| {
        other.update(cx, |view, cx| view.search_for("contract".into(), cx));
    });
    let read = |rig: &mut FileRig, view: &Entity<LauncherSection>| {
        rig.rig.window.read(|cx| {
            let view = view.read(cx);
            let files = view.tiles.iter().filter(|tile| tile.group == Group::Files);
            let files: Vec<String> = files.map(|tile| tile.title.clone()).collect();
            (
                view.answer.newest,
                view.answer.is_for(&view.asked.name),
                files,
            )
        })
    };
    let first = rig.rig.view.clone();
    let all = |rig: &mut FileRig| [read(rig, &first), read(rig, &other)];
    rig.wait("both answers", |rig| all(rig).iter().all(|view| view.1));
    let newest = all(&mut rig).map(|view| view.0).into_iter().max().unwrap();

    // Both ask at the new index, the later one before the earlier one is answered.
    search_tests::hold_answer(&rig.search, newest + 1);
    rig.make_newest("contract new.pdf");
    rig.make_newest("Report new.txt");
    rig.refresh_folders();
    rig.wait("both have asked", |rig| {
        all(rig).iter().all(|view| view.0 > newest)
    });
    search_tests::release(&rig.search);
    // The later one is answered, and before the model tells so the overtaken one is drawn.
    let search = rig.search.clone();
    wait_for("the later answer", || {
        search.results().generation == newest + 2
    });
    let asked = all(&mut rig).map(|view| view.0);
    let overtaken = if asked[0] < asked[1] { &first } else { &other };
    rig.rig.window.update(|_, cx| {
        overtaken.update(cx, |view, cx| {
            view.follow_file_state(cx);
            assert_eq!(view.answer.newest, newest + 1, "the other lacks its answer");
        });
    });
    rig.wait("both are answered", |rig| {
        all(rig).iter().all(|view| view.1)
    });
    rig.settle();
    let [
        (first_asked, _, mut reports),
        (other_asked, _, mut contracts),
    ] = all(&mut rig);
    reports.sort();
    contracts.sort();
    assert_eq!(reports, ["Report new.txt", REPORTS[0], REPORTS[1]]);
    assert_eq!(contracts, ["contract new.pdf", "contract.pdf"]);
    // One request of each for the index, and one more of the overtaken one, which nobody overtakes:
    // the other section holds its answer by then.
    assert_eq!(first_asked.max(other_asked), newest + 3);
    for _ in 0..3 {
        rig.rig.window.update(|_, cx| cx.refresh_windows());
        rig.settle();
    }
    let asked = all(&mut rig).map(|view| view.0);
    assert_eq!(asked, [first_asked, other_asked], "the asking ends");
}

#[gpui::test]
fn a_text_in_another_section_does_not_keep_the_files_to_go_on_with_away(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_slow("launcher-files-offer-overtaken", cx);
    rig.set_days(1);
    let (surface, window) = rig.open_window_too();
    let other = window.read(|cx| surface.read(cx).section.clone());
    rig.settle();
    let pick = rig.asked_recent() + 1;
    search_tests::hold_pick(&rig.search, pick);
    rig.rig.click_chip(Filter::Files);
    assert_eq!(rig.asked_recent(), pick);
    search_tests::wait_pick(&rig.search, pick);
    rig.rig.window.update(|_, cx| {
        other.update(cx, |view, cx| view.search_for("report".into(), cx));
    });
    search_tests::release(&rig.search);
    rig.wait_offered();
    let is_answered = |view: &LauncherSection| view.answer.is_for("report");
    rig.wait("the text", |rig| {
        rig.rig.window.read(|cx| is_answered(other.read(cx)))
    });
}

#[gpui::test]
fn a_new_index_without_a_new_match_moves_no_row_and_keeps_the_selection(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-index-same", &FEW_APPS, true, false, cx);
    rig.list_under_files();
    rig.rig.keys("down");
    assert_eq!(rig.selected(), REPORTS[1]);
    let place = rig.drawn(REPORTS[1], "");
    let newest = rig.newest();
    rig.make_newest("other.txt");
    rig.files.refresh();
    rig.settle_disk();
    rig.wait("the answer for the new index", |rig| {
        rig.newest() == newest + 1 && rig.is_answered_now()
    });
    rig.settle();
    assert_eq!(rig.newest(), newest + 1, "asked once");
    assert_eq!(rig.titles(), REPORTS);
    assert_eq!(rig.selected(), REPORTS[1]);
    assert_eq!(rig.drawn(REPORTS[1], ""), place);
    assert!(!rig.holds(REPORTS[0]) && !rig.holds(REPORTS[1]));
}

#[gpui::test]
fn no_match_is_said_only_after_one_fresh_look_in_each_opening(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_slow("launcher-files-look", cx);
    let no_match = Some(StateLine::NoMatch(Filter::Files));
    for opening in ["the first opening", "the next one"] {
        // Else the opening itself looks for the text that is still there.
        rig.rig.keys("backspace backspace backspace backspace");
        rig.rig.reopen();
        rig.rig.click_chip(Filter::Files);
        rig.settle_disk();
        rig.pass_some_time();
        rig.disk.set(|world| world.stuck_walks = vec!["docs"]);
        let walks = rig.walks();
        rig.rig.window.simulate_input("zzz");
        rig.wait_standing();
        rig.wait("the answer", |rig| rig.is_answered_now());
        rig.settle();
        assert_eq!(rig.rig.line(), None, "{opening}: held");
        assert_eq!(rig.bounds(SEARCHED), None, "{opening}: held");
        assert_eq!(rig.file_state(), FileState::Ready, "{opening}: quiet");
        rig.disk.set(|world| world.stuck_walks.clear());
        rig.wait("the line", |rig| rig.rig.line() == no_match);
        assert!(rig.bounds(SEARCHED).is_some(), "{opening}: with the line");
        assert_eq!(rig.walks(), walks + 1, "{opening}");

        rig.pass_some_time();
        rig.rig.window.simulate_input("z");
        rig.wait("the line of the next text", |rig| {
            rig.is_answered_now() && rig.rig.line() == no_match
        });
        rig.settle_disk();
        assert_eq!(rig.walks(), walks + 1, "{opening}: no second look");
    }

    // A section that stays open.
    rig.rig.advance(LOOK_GAP + Duration::from_secs(1));
    rig.settle();
    let walks = rig.walks();
    assert_eq!(rig.rig.line(), no_match, "time alone changes nothing");
    rig.rig.window.simulate_input("z");
    rig.wait("another look", |rig| rig.walks() == walks + 1);
    rig.wait("the line", |rig| rig.rig.line() == no_match);
}

#[gpui::test]
fn a_fresh_look_lists_the_file_that_was_missing(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_slow("launcher-files-look-finds", cx);
    rig.rig.click_chip(Filter::Files);
    rig.make_newest("contract.pdf");
    rig.pass_some_time();
    rig.rig.window.simulate_input("contract");
    rig.wait_titles(&["contract.pdf"]);
    assert_eq!(rig.rig.line(), None);
}

#[gpui::test]
fn a_fresh_look_with_nothing_due_reads_nothing_and_the_line_shows(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_slow("launcher-files-look-idle", cx);
    rig.rig.click_chip(Filter::Files);
    rig.settle_disk();
    let looks = |rig: &FileRig| rig.disk.get(|world| world.looks);
    let before = (looks(&rig), rig.walks());
    rig.rig.window.simulate_input("zzz");
    let no_match = Some(StateLine::NoMatch(Filter::Files));
    rig.wait("the line", |rig| rig.rig.line() == no_match);
    assert_eq!((looks(&rig), rig.walks()), (before.0 + 1, before.1));

    rig.settle_disk();
    rig.settle();
    let (model, told) = (rig.rig.model.clone(), Rc::new(Cell::new(0)));
    let _told = rig.rig.window.update(|_, cx| {
        let told = told.clone();
        cx.observe(&model, move |_, _| told.set(told.get() + 1))
    });
    assert!(model.update(&mut rig.rig.window, |model, _| model.look_again()));
    rig.wait("the end", |rig| {
        rig.rig.window.read(|cx| !model.read(cx).is_looking_again)
    });
    assert_eq!(told.get(), 1, "the end alone wakes the section");
}

#[gpui::test]
fn a_fresh_look_under_all_moves_no_app(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_slow("launcher-files-look-all", cx);
    rig.pass_some_time();
    rig.make_newest("zed notes.txt");
    rig.disk.set(|world| world.stuck_walks = vec!["docs"]);
    let app = |rig: &mut FileRig| {
        let id = rig.view(|view| {
            let tile = &view.tiles[0];
            assert_eq!(tile.title, "Zed");
            format!("launcher-{:?}-{}", tile.group, tile.key)
        });
        rig.rig.window.debug_bounds(id.leak()).expect("drawn")
    };
    rig.rig.window.simulate_input("zed");
    rig.wait_standing();
    assert_eq!(rig.titles(), ["Zed"]);
    let place = app(&mut rig);
    rig.disk.set(|world| world.stuck_walks.clear());
    rig.wait_titles(&["Zed", "zed notes.txt"]);
    assert_eq!(app(&mut rig), place);
    assert_eq!(rig.selected(), "Zed");
    assert!(!rig.holds("Zed") && rig.holds("zed notes.txt"));
}

#[gpui::test]
fn a_click_and_enter_open_the_file_like_an_app(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-click", &FEW_APPS, true, false, cx);
    for (shown, panels) in [(Presentation::Window, 0), (Presentation::Popover, 1)] {
        let view = rig.rig.view.clone();
        view.update(&mut rig.rig.window, |view, _| view.presentation = shown);
        rig.list_reports();
        rig.click_file(REPORTS[1]);
        rig.wait("the click", |rig| !rig.called(FileCall::Open).is_empty());
        assert_eq!(
            (rig.rig.state().0.as_str(), rig.rig.panels_closed()),
            ("", panels)
        );
        rig.list_reports();
        // The one opened before may go first now.
        while rig.selected() != REPORTS[0] {
            rig.rig.keys("down");
        }
        rig.rig.keys("enter");
        rig.wait("Enter", |rig| rig.called(FileCall::Open).len() == 2);
        assert_eq!(rig.rig.state().0, "");
        assert_eq!(rig.rig.panels_closed(), 2 * panels);
        assert_eq!(rig.called(FileCall::Open), [REPORTS[1], REPORTS[0]]);
        rig.wait("the ends", |rig| !rig.is_opening());
        rig.rig.system.set(|world| world.file_calls.clear());
        rig.rig.advance(OPEN_GUARD);
    }
    assert!(rig.rig.launched().is_empty());
    assert_eq!(rig.failure(), None);
}

#[gpui::test]
fn a_file_under_way_is_not_opened_again_until_it_ended(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-pending", &FEW_APPS, true, false, cx);
    rig.open_on_slow_disk(REPORTS[0]);
    rig.click_file(REPORTS[0]);
    rig.rig.keys("down");
    assert_eq!(rig.selected(), REPORTS[0]);
    rig.rig.enter_down(false);
    rig.rig.enter_down(true);
    rig.rig.release("enter");
    assert_eq!(rig.titles(), ALL, "nothing ran, so the text stays");
    assert!(!rig.holds(REPORTS[1]), "only that file");
    rig.answer(|_| ());
    rig.wait("the release", |rig| !rig.holds(REPORTS[0]));
    assert_eq!(rig.called(FileCall::Look), [REPORTS[0]]);
    rig.click_file(REPORTS[0]);
    rig.wait("the next opening", |rig| {
        rig.called(FileCall::Open).len() == 2
    });
}

#[gpui::test]
fn a_file_that_is_gone_leaves_the_list_and_the_user_hears_of_it(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-gone", &FEW_APPS, true, false, cx);
    rig.open_on_slow_disk(REPORTS[0]);
    rig.answer(|world| world.file_runs = Some(Err(std::io::ErrorKind::NotFound.into())));
    rig.wait_titles(&[ALL[0], ALL[2], ALL[3]]);
    assert_eq!(rig.selected(), "Reports");
    assert!(!rig.holds("Reports"), "it kept its place");
    assert!(
        rig.holds(REPORTS[1]) && rig.holds("Red pepper port"),
        "moved"
    );
    assert_eq!(rig.failure(), Some((Ran::File, REPORTS[0].into(), 1)));
    assert!(!rig.is_opening());
}

#[gpui::test]
fn a_file_that_did_not_open_stays_and_is_told_until_one_opens(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-failed", &FEW_APPS, true, false, cx);
    rig.open_on_slow_disk(REPORTS[0]);
    rig.answer(|world| world.file_refusal = Some("damaged"));
    rig.wait("the failure", |rig| rig.failure().is_some());
    assert_eq!(rig.failure(), Some((Ran::File, REPORTS[0].into(), 1)));
    assert_eq!(rig.titles(), ALL);
    rig.wait("the release", |rig| !rig.holds(REPORTS[0]));
    // Shown in its folder instead: a success too.
    rig.answer(|world| {
        world.file_refusal = None;
        world.file_runs = Some(Ok(true));
    });
    rig.click_file(REPORTS[0]);
    rig.wait("the success", |rig| rig.failure().is_none());
    assert_eq!(rig.called(FileCall::Reveal), [REPORTS[0]]);
}

#[gpui::test]
fn a_stop_ends_the_hold_and_tells_nothing(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-stop", &FEW_APPS, true, false, cx);
    rig.open_on_slow_disk(REPORTS[0]);
    assert!(rig.holds(REPORTS[0]));
    let key = rig.view(|view| view.tiles[1].key.clone());
    rig.rig.service.launcher.stop();
    rig.answer(|_| ());
    rig.wait("the release", |rig| {
        let now = rig.rig.window.executor().now();
        rig.view(|view| !view.guard.holds(&key, now))
    });
    assert_eq!(rig.failure(), None);
    assert!(rig.called(FileCall::Open).is_empty());
}

#[gpui::test]
fn a_failure_is_told_when_the_section_is_gone(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-dropped", &FEW_APPS, true, false, cx);
    rig.open_on_slow_disk(REPORTS[0]);
    let gone = rig.rig.view.downgrade();
    let (model, other) = (rig.rig.model.clone(), rig.rig.surface.clone());
    let close: CloseSection = Rc::new(|_, _| ());
    rig.rig.view = rig.rig.window.update(|window, cx| {
        let view =
            cx.new(|cx| LauncherSection::new(model, close, Presentation::Window, window, cx));
        other.update(cx, |surface, cx| {
            surface.section = view.clone();
            cx.notify();
        });
        view
    });
    rig.rig.window.run_until_parked();
    assert!(gone.upgrade().is_none());
    rig.answer(|world| world.file_refusal = Some("damaged"));
    rig.wait("the failure", |rig| rig.failure().is_some());
    assert_eq!(rig.failure(), Some((Ran::File, REPORTS[0].into(), 1)));
}

#[gpui::test]
fn the_button_shows_the_file_in_its_folder_and_does_not_open_it(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-reveal", &FEW_APPS, true, false, cx);
    for (shown, panels) in [(Presentation::Window, 0), (Presentation::Popover, 1)] {
        let view = rig.rig.view.clone();
        view.update(&mut rig.rig.window, |view, _| view.presentation = shown);
        rig.list_reports();
        let clicks = |rig: &mut FileRig| rig.rig.window.read(|cx| rig.rig.surface.read(cx).clicks);
        let before = clicks(&mut rig);
        rig.click_reveal(REPORTS[1]);
        // The guard alone would hide a click that reaches the row too.
        assert_eq!(clicks(&mut rig), before, "the button keeps its click");
        rig.wait("the reveal", |rig| !rig.called(FileCall::Reveal).is_empty());
        rig.wait("the end", |rig| !rig.is_opening());
        assert_eq!(rig.called(FileCall::Reveal), [REPORTS[1]]);
        assert!(rig.called(FileCall::Open).is_empty());
        assert_eq!(rig.rig.state().0, "");
        assert_eq!(rig.rig.panels_closed(), panels);
        rig.rig.system.set(|world| world.file_calls.clear());
        rig.rig.advance(OPEN_GUARD);
    }
    assert_eq!(rig.failure(), None);
}

#[gpui::test]
fn the_row_beside_the_button_opens_the_file_and_the_gap_under_it_nothing(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-beside", &FEW_APPS, true, false, cx);
    rig.list_reports();
    let row = rig.drawn(REPORTS[0], "").expect("drawn");
    let button = rig.drawn(REPORTS[0], "-reveal").expect("drawn");
    let next = rig.drawn(REPORTS[1], "").expect("drawn");
    let between = logic::TILE_GAP + logic::HEADING_HEIGHT;
    assert_eq!(next.top() - row.bottom(), px(between));
    rig.click_at(point(
        row.center().x,
        row.bottom() + px(logic::TILE_GAP / 2.0),
    ));
    assert_eq!(rig.rig.state().0, "report", "nothing ran");
    let clicks = |rig: &mut FileRig| rig.rig.window.read(|cx| rig.rig.surface.read(cx).clicks);
    let before = clicks(&mut rig);
    rig.click_at(point(button.left() - px(3.0), button.center().y));
    assert_eq!(clicks(&mut rig), before + 1);
    rig.wait("the click", |rig| !rig.called(FileCall::Open).is_empty());
    assert_eq!(rig.called(FileCall::Open), [REPORTS[0]]);
    assert!(rig.called(FileCall::Reveal).is_empty());
}

#[gpui::test]
fn the_button_does_nothing_while_the_file_is_held(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-reveal-held", &FEW_APPS, true, false, cx);
    rig.type_held_back("report");
    rig.let_through();
    assert!(rig.holds(REPORTS[0]), "it just came");
    rig.click_reveal(REPORTS[0]);
    let search = rig.view(|view| view.query.clone());
    assert_eq!(search, "report", "nothing ran");
    rig.rig.advance(OPEN_GUARD);

    rig.rig
        .system
        .set(|world| world.file_held = Some(FileCall::Look));
    rig.click_reveal(REPORTS[0]);
    rig.wait("the look at the file", |rig| {
        !rig.called(FileCall::Look).is_empty()
    });
    rig.list_reports();
    assert!(rig.holds(REPORTS[0]) && !rig.holds(REPORTS[1]));
    rig.click_reveal(REPORTS[0]);
    rig.click_file(REPORTS[0]);
    assert_eq!(rig.titles(), ALL, "nothing ran, so the text stays");
    rig.answer(|_| ());
    rig.wait("the release", |rig| !rig.holds(REPORTS[0]));
    assert_eq!(rig.called(FileCall::Look), [REPORTS[0]]);
    assert_eq!(rig.called(FileCall::Reveal), [REPORTS[0]]);
    assert!(rig.called(FileCall::Open).is_empty());
}

#[gpui::test]
fn a_file_that_could_not_be_shown_is_told_and_one_that_is_gone_leaves(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-reveal-failed", &FEW_APPS, true, false, cx);
    rig.rig
        .system
        .set(|world| world.file_refusal = Some("damaged"));
    rig.list_reports();
    rig.click_reveal(REPORTS[0]);
    rig.wait("the failure", |rig| rig.failure().is_some());
    assert_eq!(rig.failure(), Some((Ran::File, REPORTS[0].into(), 1)));
    rig.wait("the release", |rig| !rig.is_opening());
    rig.rig.advance(OPEN_GUARD);
    rig.list_reports();
    rig.rig
        .system
        .set(|world| world.file_held = Some(FileCall::Look));
    rig.click_reveal(REPORTS[0]);
    rig.list_reports();
    rig.answer(|world| world.file_runs = Some(Err(std::io::ErrorKind::NotFound.into())));
    rig.wait_titles(&[ALL[0], ALL[2], ALL[3]]);
    assert_eq!(rig.failure(), Some((Ran::File, REPORTS[0].into(), 2)));
}

#[gpui::test]
fn the_secondary_key_and_enter_show_the_selected_file_once(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-reveal-key", &FEW_APPS, true, false, cx);
    rig.list_reports();
    assert_eq!(rig.selected(), "Reports");
    rig.reveal_down(false);
    rig.rig.release("enter");
    assert_eq!(rig.titles(), ALL, "nothing on an app");
    assert!(rig.rig.launched().is_empty());

    rig.select(REPORTS[1]);
    rig.reveal_down(false);
    rig.wait("the reveal", |rig| !rig.called(FileCall::Reveal).is_empty());
    rig.wait("the end", |rig| !rig.is_opening());
    assert_eq!(rig.rig.state().0, "");
    rig.list_reports();
    rig.select(REPORTS[1]);
    for _ in 0..3 {
        rig.reveal_down(true);
    }
    assert_eq!(rig.titles(), ALL, "a held key runs nothing");
    rig.rig.release("enter");
    assert_eq!(rig.called(FileCall::Look), [REPORTS[1]]);
    assert_eq!(rig.called(FileCall::Reveal), [REPORTS[1]]);
    assert!(rig.called(FileCall::Open).is_empty());
}

#[gpui::test]
fn a_long_name_and_folder_leave_the_row_its_height_and_the_button_inside(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-long", &FEW_APPS, true, false, cx);
    let name = format!("Report {}", "w".repeat(193));
    let folder = rig.dir.join("docs").join("long folder ".repeat(12).trim());
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(&name), "").unwrap();
    rig.files.refresh_now();
    rig.wait("the folder is read again", |rig| {
        let read = &rig.files.folders()[0];
        read.state == FolderState::Ready && read.entries == 4
    });
    rig.rig.click_chip(Filter::Files);
    rig.rig.window.simulate_input("report");
    rig.wait("the long file", |rig| rig.titles().contains(&name));
    for layout in [Layout::Grid, Layout::List] {
        let view = rig.rig.view.clone();
        view.update(&mut rig.rig.window, |view, cx| {
            view.layout = layout;
            cx.notify();
        });
        for width in [308.0, 356.0] {
            rig.rig.window.simulate_resize(size(px(width), px(400.0)));
            rig.rig.window.run_until_parked();
            rig.rig.window.update(|window, _| window.refresh());
            rig.rig.window.run_until_parked();
            let row = rig.drawn(&name, "").expect("drawn");
            assert_eq!(row.size, size(px(width), px(logic::FILE_HEIGHT)));
            let text = rig.drawn(&name, "-text").expect("drawn");
            let button = rig.drawn(&name, "-reveal").expect("drawn");
            for part in [text, button] {
                assert!(
                    part.is_contained_within(&row),
                    "{layout:?} {width}: {part:?}"
                );
            }
            assert!(text.right() < button.left() && text.size.width > px(100.0));
            // Two lines and the outline of 2 pt on both sides.
            assert!(text.size.height <= px(logic::FILE_HEIGHT - 4.0));
        }
    }
}

#[gpui::test]
fn only_a_file_that_is_still_in_the_cloud_has_the_mark(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-cloud", &FEW_APPS, true, false, cx);
    rig.list_reports();
    assert_eq!(rig.drawn(REPORTS[0], "-cloud"), None);
    // No file of a test can be in the cloud, so only the tile says so.
    let view = rig.rig.view.clone();
    view.update(&mut rig.rig.window, |view, cx| {
        let tile = view.tiles.iter_mut().find(|tile| tile.title == REPORTS[0]);
        if let TileKind::File(file) = &mut tile.unwrap().kind {
            Arc::make_mut(file).is_cloud_only = true;
        }
        cx.notify();
    });
    rig.rig.window.run_until_parked();
    let mark = rig.drawn(REPORTS[0], "-cloud").expect("drawn");
    let button = rig.drawn(REPORTS[0], "-reveal").expect("drawn");
    assert!(mark.right() < button.left());
    assert_eq!(rig.drawn(REPORTS[1], "-cloud"), None);
}

impl FileRig {
    /// Lists `REPORTS` under the chip `Files`, `days` days after the day of their date.
    #[track_caller]
    fn list_after_days(&mut self, days: u64) {
        self.set_days(days);
        self.list_under_files();
    }

    pub(super) fn set_days(&mut self, days: u64) {
        let clock = 4_000_000_000 - START + days * 86_400;
        self.rig.system.set(|world| world.clock = clock);
    }

    /// Sets the clock to noon of the local day number `day`.
    fn set_noon(&mut self, day: i64) {
        let clock = local(day, 12, 0) - START;
        self.rig.system.set(|world| world.clock = clock);
    }

    pub(super) fn file_rows(&mut self) -> Vec<Row> {
        self.view(|view| view.rows.keys().to_vec())
    }
}

/// The rows of `REPORTS`, the second one under `period`.
fn reports_under(period: Period) -> [Row; 4] {
    [
        Row::FileHeading(FileHeading::Best),
        Row::File(0),
        Row::FileHeading(FileHeading::Time(period)),
        Row::File(1),
    ]
}

#[gpui::test]
fn on_the_next_day_the_open_list_asks_once_and_moves_its_files(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-day", &FEW_APPS, true, false, cx);
    rig.list_after_days(0);
    assert_eq!(rig.file_rows(), reports_under(Period::Today));
    let newest = rig.newest();
    let redraw = |rig: &mut FileRig| {
        rig.rig.window.update(|window, _| window.refresh());
        rig.rig.window.run_until_parked();
    };
    redraw(&mut rig);
    assert_eq!(rig.newest(), newest, "the same day");

    rig.set_days(1);
    redraw(&mut rig);
    assert_eq!(rig.titles(), REPORTS, "they stay until the answer is there");
    rig.wait("the answer of the new day", |rig| {
        rig.file_rows() == reports_under(Period::Yesterday)
    });
    assert!(!rig.holds(REPORTS[0]) && rig.holds(REPORTS[1]));
    redraw(&mut rig);
    assert_eq!(rig.newest(), newest + 1, "asked once");
    assert_eq!(rig.selected(), REPORTS[0]);
}

#[gpui::test]
fn a_heading_of_files_keeps_its_height_and_its_number_in_every_language(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-heading", &FEW_APPS, true, false, cx);
    // The files are of October 2096.
    rig.list_after_days(100);
    let october = Period::Month {
        month: 10,
        year: Some(2096),
    };
    assert_eq!(rig.file_rows(), reports_under(october));
    let id = format!("launcher-heading-{:?}", FileHeading::Time(october));
    let part = |name: &str| -> &'static str { format!("{id}{name}").leak() };
    let (whole, name, count) = (part(""), part("-name"), part("-count"));
    for language in &i18n::LANGUAGES {
        for (width, is_cut) in [(308.0, false), (80.0, true)] {
            let at = format!("{} at {width}", language.code);
            rig.rig.window.update(|window, cx| {
                cx.set_global(ShownLocale(language.code));
                window.refresh();
            });
            rig.rig.window.simulate_resize(size(px(width), px(700.0)));
            rig.rig.window.run_until_parked();
            rig.rig.window.update(|window, _| window.refresh());
            rig.rig.window.run_until_parked();
            let mut drawn = |id| rig.rig.window.debug_bounds(id).expect("drawn");
            let (whole, name, count) = (drawn(whole), drawn(name), drawn(count));
            assert_eq!(
                whole.size,
                size(px(width), px(logic::HEADING_HEIGHT)),
                "{at}"
            );
            for part in [name, count] {
                let is_beside = part.left() >= whole.left() && part.right() <= whole.right();
                assert!(is_beside && part.top() == whole.top(), "{at}: {part:?}");
                assert!(part.bottom() <= whole.bottom(), "{at}: {part:?}");
            }
            assert!(name.right() < count.left(), "{at}");
            assert!(count.size.width > px(4.0), "{at}: {count:?}");
            if is_cut {
                assert!(
                    count.right() > px(width - 20.0),
                    "{at}: the name takes the rest"
                );
            }
        }
    }
    let best = format!("launcher-heading-{:?}-count", FileHeading::Best);
    assert_eq!(rig.rig.window.debug_bounds(best.leak()), None);
}

#[test]
fn every_heading_of_files_has_its_text_in_every_language() {
    let periods = [
        Period::Today,
        Period::Yesterday,
        Period::PastWeek,
        Period::Year(2024),
        Period::NoDate,
    ];
    let months = (1..=12).flat_map(|month| {
        [None, Some(2025)].map(|year| FileHeading::Time(Period::Month { month, year }))
    });
    let mut headings = vec![FileHeading::Best, FileHeading::Recent];
    headings.extend(periods.map(FileHeading::Time));
    headings.extend(months);
    for language in &i18n::LANGUAGES {
        let names: Vec<String> = headings
            .iter()
            .map(|heading| file_heading_name(*heading, language.code))
            .collect();
        for name in &names {
            let is_text = !name.trim().is_empty() && !name.contains(['%', '_']);
            assert!(is_text, "{}: {name:?}", language.code);
        }
        let distinct: std::collections::BTreeSet<&String> = names.iter().collect();
        assert_eq!(distinct.len(), names.len(), "{}: {names:?}", language.code);
    }
    let recent = |locale| file_heading_name(FileHeading::Recent, locale);
    assert_eq!(recent("en"), "Continue");
    for language in i18n::LANGUAGES.iter().filter(|other| other.code != "en") {
        assert_ne!(recent(language.code), recent("en"), "{}", language.code);
    }
    let december = |year| FileHeading::Time(Period::Month { month: 12, year });
    for (locale, alone, with_year) in [
        ("en", "December", "December 2025"),
        ("es-ES", "Diciembre", "Diciembre de 2025"),
        ("ja", "12月", "2025年12月"),
        ("ru", "Декабрь", "Декабрь 2025"),
        ("uk", "Грудень", "Грудень 2025"),
    ] {
        assert_eq!(file_heading_name(december(None), locale), alone);
        assert_eq!(file_heading_name(december(Some(2025)), locale), with_year);
    }
}

const NEW: &str = "Report new.txt";
const OF_2096: Period = Period::Year(2096);

/// The rows of `REPORTS` under `OF_2096` alone.
fn rows_of_2096() -> Vec<Row> {
    let heading = Row::FileHeading(FileHeading::Time(OF_2096));
    vec![heading, Row::File(0), Row::File(1)]
}

impl FileRig {
    /// Lists `NEW` as the best match over `REPORTS`, which are of `OF_2096`.
    #[track_caller]
    pub(super) fn list_two_times(&mut self) {
        self.make_newest(NEW);
        self.refresh_folders();
        self.settle_disk();
        self.set_days(1257);
        self.rig.click_chip(Filter::Files);
        self.rig.window.simulate_input("report");
        self.wait_all_times();
        self.settle();
        self.rig.advance(OPEN_GUARD);
    }

    /// Lists `NEW`, `REPORTS` and the older files, which are of `times` times in all.
    #[track_caller]
    fn list_many_times(&mut self, times: usize) {
        self.make_newest(NEW);
        self.refresh_folders();
        self.settle_disk();
        self.set_days(1257);
        self.rig.click_chip(Filter::Files);
        self.rig.window.simulate_input("report");
        self.wait("the times", |rig| {
            rig.is_answered(None) && rig.bars().len() == times
        });
        self.settle();
        self.rig.advance(OPEN_GUARD);
    }

    /// Waits for the answer to the newest request, and for its rows of all times.
    #[track_caller]
    fn wait_all_times(&mut self) {
        self.wait("all times", |rig| {
            rig.is_answered(None) && rig.titles() == [NEW, REPORTS[0], REPORTS[1]]
        });
        let year = Row::FileHeading(FileHeading::Time(OF_2096));
        let best = Row::FileHeading(FileHeading::Best);
        let files = [Row::File(0), Row::File(1), Row::File(2)];
        let [first, second, third] = files;
        assert_eq!(self.file_rows(), [best, first, year, second, third]);
    }

    /// Whether the shown answer is that to the newest request, made for `period` or for all, and
    /// for the stretch of time that is wanted.
    pub(super) fn is_answered(&mut self, period: Option<Period>) -> bool {
        self.view(|view| {
            let (answer, results) = (&view.answer, &view.answer.results);
            let span = period.and_then(|period| answer.times.span(period));
            answer.only == period
                && results.generation == answer.newest
                && results.between == answer.between
                && results.only == span.map(Only::Span)
        })
    }

    #[track_caller]
    fn click_drawn(&mut self, id: &'static str) {
        let at = self.rig.window.debug_bounds(id).expect("drawn");
        self.click_at(at.center());
    }

    /// Enter, a click and the release of a long press on the first row, all in no time.
    #[track_caller]
    fn try_first_row(&mut self) {
        self.rig.keys("enter");
        let first = self.titles()[0].clone();
        self.click_file(&first);
        let row = self.drawn(&first, "").expect("drawn").center();
        let (x, y) = (row.x.into(), row.y.into());
        self.rig.press_and_release(1, 0, x, y);
        self.rig.work();
    }

    /// Clicks the heading of `OF_2096` and waits for the answer.
    #[track_caller]
    fn narrow(&mut self) {
        self.click_drawn(heading_id(OF_2096));
        self.wait("one time", |rig| rig.is_answered(Some(OF_2096)));
    }

    fn only(&mut self) -> Option<Period> {
        self.view(|view| view.answer.only)
    }

    fn number(&mut self) -> Option<usize> {
        self.view(|view| view.answer.count(&view.query, FileHeading::Time(OF_2096)))
    }

    /// Does `change`, whose answer the section takes for an older one until `let_through`, and
    /// waits until that answer, made for `only`, is there.
    fn hold_back(
        &mut self,
        only: Option<Period>,
        change: impl FnOnce(&mut LauncherSection, &mut Window, &mut Context<LauncherSection>),
    ) {
        let view = self.rig.view.clone();
        let asked = self.rig.window.update(|window, cx| {
            view.update(cx, |view, cx| {
                change(view, window, cx);
                view.answer.newest += 1;
                view.answer.newest - 1
            })
        });
        let search = self.search.clone();
        wait_for("the answer", || search.results().generation == asked);
        self.settle();
        assert_eq!(self.only(), only);
    }

    pub(super) fn redraw(&mut self) {
        self.rig.window.update(|window, _| window.refresh());
        self.rig.window.run_until_parked();
    }
}

fn heading_id(period: Period) -> &'static str {
    format!("launcher-heading-{:?}", FileHeading::Time(period)).leak()
}

const BACK: &str = "launcher-all-times";
const STRIP: &str = "launcher-strip";

/// The bar of `period`, or its `part`: "-name", and "-bar" or, of the chosen one, "-chosen".
fn bar_id(period: Period, part: &str) -> &'static str {
    format!("launcher-strip-{period:?}{part}").leak()
}

impl FileRig {
    fn bars(&mut self) -> Vec<strip::Bar> {
        self.view(|view| strip::bars(&view.answer, &view.asked))
    }

    /// The keys from the field to the first heading with a control: past the chips, the refresh
    /// button, the chips of what was understood and the bars.
    fn tabs_to_heading(&mut self) -> String {
        let understood = self.view(|view| match view.has_understood() {
            true => view.understood_chips("en").len(),
            false => 0,
        });
        "tab ".repeat(Filter::ALL.len() + 1 + understood + self.bars().len() + 1)
    }

    pub(super) fn bounds(&mut self, id: &'static str) -> Option<Bounds<Pixels>> {
        self.rig.window.debug_bounds(id)
    }

    /// The room of the strip, which must stand between the chips, with the row of what was
    /// understood if there is one, and the list.
    #[track_caller]
    pub(super) fn strip(&mut self) -> Bounds<Pixels> {
        let strip = self.bounds(STRIP).expect("the room of the strip");
        let chips = self.view(|view| view.chip_rows) as f32 * (logic::CHIP_HEIGHT + tokens::GAP);
        let understood = match self.bounds(UNDERSTOOD) {
            Some(_) => logic::CHIP_HEIGHT + tokens::GAP,
            None => 0.0,
        };
        let top = logic::SEARCH_HEIGHT + tokens::GAP + chips + understood;
        assert_eq!(strip.top(), px(top));
        assert_eq!(strip.size.height, px(logic::STRIP_HEIGHT));
        strip
    }

    /// Whether the bar of `period` is drawn, and as the chosen one.
    fn is_drawn_chosen(&mut self, period: Period) -> Option<bool> {
        let chosen = self.bounds(bar_id(period, "-chosen")).is_some();
        let plain = self.bounds(bar_id(period, "-bar")).is_some();
        assert!(!(chosen && plain));
        (chosen || plain).then_some(chosen)
    }

    /// Makes a file that matches "report" in each of `years`.
    fn make_in_years(&self, years: std::ops::Range<u64>) {
        for year in years {
            let days = (year - 1970) * 365 + (year - 1969) / 4 + 180;
            let date = std::time::UNIX_EPOCH + Duration::from_secs(days * 86_400);
            let path = self.dir.join("docs").join(format!("Report {year}.txt"));
            let file = std::fs::File::create(path).unwrap();
            file.set_modified(date).unwrap();
        }
    }
}

#[gpui::test]
fn the_strip_has_its_room_above_the_list_only_under_files_with_a_text_and_the_search_on(
    cx: &mut TestAppContext,
) {
    let mut rig = FileRig::open("launcher-strip-room", &FEW_APPS, true, false, cx);
    let docs = rig.dir.join("docs");
    let height = |rig: &mut FileRig| rig.view(|view| view.height());
    let rows_height = |rig: &mut FileRig| {
        rig.view(|view| {
            logic::section_height(
                view.rows.keys(),
                view.layout,
                view.chip_rows,
                false,
                false,
                PhraseSize::default(),
            )
        })
    };
    rig.list_two_times();
    rig.strip();
    let more = logic::STRIP_HEIGHT + tokens::GAP;
    assert_eq!(height(&mut rig), rows_height(&mut rig) + more);

    for filter in [Filter::Apps, Filter::Actions, Filter::All] {
        rig.rig.click_chip(filter);
        let is_row = filter == Filter::All;
        assert_eq!(rig.bounds(STRIP).is_some(), is_row, "{filter:?}");
        assert_eq!(height(&mut rig), rows_height(&mut rig), "{filter:?}");
    }
    rig.rig.keys("escape");
    rig.rig.window.simulate_input("zed");
    rig.wait("the answer", |rig| rig.is_answered(None));
    assert_eq!(rig.titles(), ["Zed"]);
    assert_eq!(rig.bounds(STRIP), None, "apps alone");
    assert_eq!(rig.view(|view| view.rows.len()), 1);
    rig.rig.keys("escape");
    rig.rig.window.simulate_input("report");
    rig.rig.click_chip(Filter::Files);
    rig.strip();
    rig.rig.keys("escape");
    assert_eq!(rig.bounds(STRIP), None, "a blank text");
    rig.rig.window.simulate_input("report");
    rig.strip();
    rig.set(false, &[&docs]);
    assert_eq!(rig.bounds(STRIP), None, "the search off");
    rig.set(true, &[]);
    assert_eq!(rig.bounds(STRIP), None, "no folder");
    rig.set(true, &[&docs]);
    rig.strip();
}

#[gpui::test]
fn no_answer_moves_the_list_under_the_strip(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-strip-shift", &FEW_APPS, true, false, cx);
    rig.rig.click_chip(Filter::Files);
    rig.type_held_back("report");
    assert!(rig.bars().is_empty(), "no answer yet");
    let room = rig.strip();
    rig.let_through();
    assert_eq!(rig.bars().len(), 1);
    assert_eq!(rig.strip(), room, "the first answer");

    let heading = |rig: &mut FileRig| rig.bounds(heading_id(OF_2096)).map(|row| row.top());
    rig.rig.keys("escape");
    rig.list_two_times();
    let year = heading(&mut rig).expect("drawn");
    let first = rig.drawn(NEW, "").expect("drawn");
    let list_top = room.bottom() + px(tokens::GAP + logic::HEADING_HEIGHT);
    assert_eq!(first.top(), list_top);
    rig.type_held_back("report ");
    assert_eq!(rig.drawn(NEW, ""), Some(first), "before the answer");
    rig.let_through();
    assert_eq!(rig.drawn(NEW, ""), Some(first), "after the answer");
    assert_eq!(heading(&mut rig), Some(year));
    assert_eq!(rig.strip(), room);

    rig.type_held_back("reportless");
    assert_eq!(rig.strip(), room);
    rig.let_through();
    assert!(rig.titles().is_empty() && rig.bars().is_empty());
    assert_eq!(rig.strip(), room, "without a match");
}

#[gpui::test]
fn each_time_has_its_bar_and_more_matches_a_taller_one(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-strip-bars", &FEW_APPS, true, false, cx);
    rig.list_two_times();
    let bars = rig.bars();
    let counts: Vec<usize> = bars.iter().map(|bar| bar.count).collect();
    assert_eq!((counts.as_slice(), bars[1].period), (&[1, 2][..], OF_2096));
    let strip = rig.strip();
    let [new, year] = [0, 1].map(|index| {
        let period = bars[index].period;
        let button = rig.bounds(bar_id(period, "")).expect("drawn");
        let bar = rig.bounds(bar_id(period, "-bar")).expect("drawn");
        let name = rig.bounds(bar_id(period, "-name")).expect("drawn");
        assert!(button.top() == strip.top() && button.bottom() == strip.bottom());
        assert!(name.top() > bar.bottom() && name.bottom() < button.bottom());
        (button, bar)
    });
    assert!(new.0.left() == strip.left() && year.0.left() > new.0.right());
    assert_eq!(new.1.bottom(), year.1.bottom());
    assert_eq!(year.1.size.height, px(logic::BAR_HEIGHT));
    assert!(new.1.size.height < year.1.size.height && new.1.size.height > px(2.0));
}

#[gpui::test]
fn a_click_on_a_bar_lists_its_time_alone_and_on_the_chosen_one_all(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-strip-click", &FEW_APPS, true, false, cx);
    rig.list_two_times();
    let newest = rig.newest();
    let (bars, room) = (rig.bars(), rig.strip());
    let year = bar_id(OF_2096, "");
    let place = rig.bounds(year);
    assert_eq!(rig.is_drawn_chosen(OF_2096), Some(false));

    rig.click_drawn(year);
    assert_eq!(rig.is_drawn_chosen(OF_2096), Some(true), "at once");
    rig.wait("one time", |rig| rig.is_answered(Some(OF_2096)));
    assert_eq!((rig.newest(), rig.number()), (newest + 1, Some(2)));
    assert_eq!(
        (rig.file_rows(), rig.selected()),
        (rows_of_2096(), REPORTS[0].into())
    );
    assert!(rig.rig.field_focused());
    assert_eq!(rig.is_drawn_chosen(OF_2096), Some(true));
    assert_eq!(rig.is_drawn_chosen(bars[0].period), Some(false), "it stays");
    assert_eq!((rig.bounds(year), rig.strip()), (place, room));

    // From one time to another.
    rig.click_drawn(bar_id(bars[0].period, ""));
    assert_eq!(rig.only(), Some(bars[0].period));
    rig.wait("the other time", |rig| {
        rig.is_answered(Some(bars[0].period))
    });
    assert_eq!(rig.titles(), [NEW]);

    rig.click_drawn(bar_id(bars[0].period, ""));
    assert_eq!((rig.only(), rig.newest()), (None, newest + 3));
    rig.wait_all_times();
    assert_eq!(rig.bars(), bars);
    assert_eq!(rig.is_drawn_chosen(bars[0].period), Some(false));
    assert!(rig.called(FileCall::Look).is_empty(), "no file opened");
}

#[gpui::test]
fn a_double_click_on_a_bar_does_one_step(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-strip-twice", &FEW_APPS, true, false, cx);
    rig.list_two_times();
    for only in [Some(OF_2096), None] {
        let at = rig.bounds(bar_id(OF_2096, "")).expect("drawn").center();
        rig.click_at(at);
        rig.rig.click_number(2, at.x.into(), at.y.into());
        assert_eq!(rig.only(), only);
        rig.wait("the answer", |rig| rig.is_answered(only));
    }
}

#[gpui::test]
fn a_time_without_a_row_has_its_bar_and_its_files_behind_it(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-strip-no-row", &FEW_APPS, true, false, cx);
    for number in 0..MAX_HITS as u64 {
        rig.make_newer(&format!("Report {number}.txt"), number);
    }
    rig.refresh_folders();
    rig.settle_disk();
    rig.set_days(1257);
    rig.rig.click_chip(Filter::Files);
    rig.rig.window.simulate_input("report");
    rig.wait("the files", |rig| {
        rig.is_answered(None) && rig.bars().iter().any(|bar| bar.count >= MAX_HITS)
    });
    rig.settle();
    let heading = Row::FileHeading(FileHeading::Time(OF_2096));
    assert!(!rig.file_rows().contains(&heading), "no row");
    rig.click_drawn(bar_id(OF_2096, ""));
    rig.wait("one time", |rig| rig.is_answered(Some(OF_2096)));
    assert_eq!(rig.file_rows(), rows_of_2096());
}

#[gpui::test]
fn tab_reaches_the_bars_and_enter_and_space_do_what_a_click_does(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-strip-keys", &FEW_APPS, true, false, cx);
    rig.list_two_times();
    // Past the chips, the refresh button and the first bar; the headings come later.
    let to_year = &"tab ".repeat(Filter::ALL.len() + 3);
    let focused = |rig: &mut FileRig| {
        let view = rig.rig.view.clone();
        rig.rig.window.update(|window, cx| {
            let bars = &view.read(cx).bar_focus;
            let bar = bars.iter().find(|(_, focus)| focus.is_focused(window));
            bar.map(|(period, _)| *period)
        })
    };
    for (key, only) in [
        ("enter", Some(OF_2096)),
        ("enter", None),
        ("space", Some(OF_2096)),
        ("space", None),
    ] {
        rig.rig.keys(to_year);
        assert_eq!(focused(&mut rig), Some(OF_2096), "{key}");
        rig.rig.keys("shift-tab");
        assert!(focused(&mut rig).is_some_and(|period| period != OF_2096));
        rig.rig.keys("tab");
        rig.rig.keys(key);
        assert_eq!(rig.only(), only, "{key}");
        assert!(rig.rig.field_focused(), "{key}");
        rig.wait("the answer", |rig| rig.is_answered(only));
    }
    assert!(rig.called(FileCall::Look).is_empty(), "no file opened");

    // A bar with the keyboard that goes with a new day loses no key.
    rig.rig.keys(to_year);
    assert!(!rig.rig.field_focused());
    let newest_bar = rig.bars()[0].period;
    rig.rig.keys("shift-tab");
    assert_eq!(focused(&mut rig), Some(newest_bar));
    rig.set_days(1257 + 800);
    rig.redraw();
    rig.wait("the new day", |rig| {
        rig.is_answered(None) && rig.bars().iter().all(|bar| bar.period != newest_bar)
    });
    rig.redraw();
    assert!(rig.rig.field_focused());
}

#[gpui::test]
fn many_bars_stay_in_one_line_and_the_last_one_is_reached(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-strip-many", &FEW_APPS, true, false, cx);
    rig.make_in_years(2070..2096);
    rig.list_many_times(28);
    let (room, last) = (rig.strip(), Period::Year(2070));
    assert_eq!(rig.bars().last().map(|bar| bar.period), Some(last));
    let is_inside = |rig: &mut FileRig, period| {
        let bar = rig.bounds(bar_id(period, "")).expect("drawn");
        assert_eq!((bar.top(), bar.size.height), (room.top(), room.size.height));
        bar.left() >= room.left() && bar.right() <= room.right()
    };
    let first = rig.bars()[0].period;
    assert!(is_inside(&mut rig, first) && !is_inside(&mut rig, last));

    let to_last = "tab ".repeat(Filter::ALL.len() + 1 + 28);
    rig.rig.keys(&to_last);
    assert!(is_inside(&mut rig, last) && !is_inside(&mut rig, first));
    rig.rig.keys("enter");
    assert_eq!(rig.only(), Some(last));
    rig.wait("the last time", |rig| rig.is_answered(Some(last)));
    assert!(is_inside(&mut rig, last), "the chosen one stays in view");

    // The user scrolls the chosen bar away: it does not come back by itself.
    let scroll = |rig: &mut FileRig, y: f32| {
        let position = room.center();
        let delta = gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(y)));
        rig.rig.window.simulate_event(gpui::ScrollEvent {
            position,
            delta,
            ..Default::default()
        });
        rig.redraw();
    };
    scroll(&mut rig, 5000.0);
    assert!(is_inside(&mut rig, first) && !is_inside(&mut rig, last));

    // A time chosen by its heading.
    rig.click_drawn(BACK);
    rig.wait("all times", |rig| rig.is_answered(None));
    let view = rig.rig.view.clone();
    rig.rig.window.update(|window, cx| {
        view.update(cx, |view, cx| view.show_only(Some(last), window, cx));
    });
    rig.redraw();
    assert!(is_inside(&mut rig, last));
    rig.wait("the last time", |rig| rig.is_answered(Some(last)));

    rig.rig.window.simulate_input(" ");
    rig.redraw();
    assert!(
        is_inside(&mut rig, first),
        "a new text starts at the newest"
    );
}

impl FileRig {
    /// Lists 28 times, chooses the first bar and takes the keyboard along the bars until that one
    /// left the view; the last bar, which has the keyboard then.
    #[track_caller]
    fn leave_the_chosen_bar(&mut self) -> Period {
        self.make_in_years(2070..2096);
        self.list_many_times(28);
        let (first, last) = (self.bars()[0].period, Period::Year(2070));
        self.click_drawn(bar_id(first, ""));
        self.wait("the first time", |rig| rig.is_answered(Some(first)));
        let to_last = "tab ".repeat(Filter::ALL.len() + 1 + self.bars().len());
        self.rig.keys(&to_last);
        self.redraw();
        assert!(!self.is_in_strip(first) && self.is_in_strip(last));
        last
    }

    /// Whether the whole bar of `period` is in view.
    fn is_in_strip(&mut self, period: Period) -> bool {
        let bar = self.bounds(bar_id(period, "")).expect("drawn");
        let room = self.strip();
        bar.left() >= room.left() && bar.right() <= room.right()
    }
}

#[gpui::test]
fn a_press_moves_no_bar_so_its_release_chooses_the_one_under_it(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-strip-press", &FEW_APPS, true, false, cx);
    let last = rig.leave_the_chosen_bar();
    assert!(!rig.rig.field_focused());
    let bar = rig.bounds(bar_id(last, "")).unwrap();
    rig.press(bar.center());
    rig.redraw();
    assert!(rig.rig.field_focused());
    rig.release(bar.center());
    assert_eq!(rig.only(), Some(last));
}

#[gpui::test]
fn the_keyboard_that_leaves_the_strip_moves_no_bar(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-strip-leave", &FEW_APPS, true, false, cx);
    let last = rig.leave_the_chosen_bar();
    let bar = rig.bounds(bar_id(last, ""));
    rig.rig.keys("tab");
    rig.redraw();
    assert_eq!(rig.view(|view| view.focused_bar), None);
    assert_eq!(rig.bounds(bar_id(last, "")), bar);

    let first = rig.bars()[0].period;
    let to_first = "shift-tab ".repeat(rig.bars().len());
    rig.rig.keys(&to_first);
    rig.redraw();
    assert!(rig.is_in_strip(first), "it got the keyboard");
}

#[gpui::test]
fn a_chosen_bar_that_an_answer_moves_comes_into_view(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-strip-moved", &FEW_APPS, true, false, cx);
    // 20 August 2100, and the days before it: one in each time down to February but yesterday.
    let now = NOW + 160 * DAY;
    for days in [0, 3, 15, 40, 70, 100, 130, 160, 190] {
        rig.make_newer(&format!("Report {days}.txt"), now - days * DAY);
    }
    rig.read_new_files();
    rig.set_days(1257 + 160);
    rig.rig.click_chip(Filter::Files);
    rig.rig.fit(308.0);
    let february = Period::Month {
        month: 2,
        year: None,
    };
    let periods =
        |rig: &mut FileRig| -> Vec<Period> { rig.bars().iter().map(|bar| bar.period).collect() };
    rig.type_anew("zzz", None);
    rig.search_held_back("report from february", Some(february));
    rig.redraw();
    assert_eq!(periods(&mut rig), [february]);
    assert!(rig.is_in_strip(february), "before the answer");
    rig.let_through();
    rig.wait("the answer", |rig| rig.is_answered(Some(february)));
    rig.redraw();
    let bars = periods(&mut rig);
    assert_eq!(bars.iter().position(|period| *period == february), Some(8));
    assert!(rig.is_in_strip(february), "after the answer");

    let position = rig.strip().center();
    rig.rig.window.simulate_event(gpui::ScrollEvent {
        position,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(5000.0))),
        ..Default::default()
    });
    rig.redraw();
    assert!(rig.is_in_strip(Period::Today) && !rig.is_in_strip(february));
    let newest = rig.newest();
    rig.make_newer("Report late.txt", now - 1);
    rig.read_new_files();
    rig.wait("the same bars", |rig| {
        rig.newest() > newest && rig.is_answered(Some(february)) && rig.bars()[0].count == 2
    });
    rig.redraw();
    assert_eq!(periods(&mut rig), bars);
    assert!(rig.is_in_strip(Period::Today) && !rig.is_in_strip(february));

    // Past the chips, the refresh button and the chip of the time.
    rig.rig.keys(&"tab ".repeat(Filter::ALL.len() + 3));
    rig.redraw();
    assert_eq!(rig.view(|view| view.focused_bar), Some(Period::Today));
    rig.make_newer("Report yesterday.txt", now - DAY);
    rig.read_new_files();
    rig.wait("one bar more", |rig| rig.bars().len() == bars.len() + 1);
    rig.redraw();
    assert!(rig.is_in_strip(Period::Today), "it has the keyboard");
}

#[gpui::test]
fn a_bar_with_the_keyboard_that_an_answer_moves_comes_into_view(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-strip-pushed", &FEW_APPS, true, false, cx);
    // 20 August 2100, with files of the days before it but none of today or yesterday.
    let now = NOW + 160 * DAY;
    for days in [3, 15, 40, 70, 100, 130, 160, 190] {
        rig.make_newer(&format!("Report {days}.txt"), now - days * DAY);
    }
    rig.read_new_files();
    rig.set_days(1257 + 160);
    rig.rig.click_chip(Filter::Files);
    rig.rig.fit(308.0);
    rig.type_anew("report", None);
    rig.redraw();
    let bars: Vec<Period> = rig.bars().iter().map(|bar| bar.period).collect();
    let in_view = bars.iter().filter(|period| rig.is_in_strip(**period));
    let in_view = in_view.count();
    assert!(0 < in_view && in_view < bars.len());
    let last = bars[in_view - 1];

    // Past the chips and the refresh button.
    let to_last = "tab ".repeat(Filter::ALL.len() + 1 + in_view);
    rig.rig.keys(&to_last);
    rig.redraw();
    assert_eq!(rig.view(|view| view.focused_bar), Some(last));
    assert!(rig.is_in_strip(last) && !rig.is_in_strip(bars[in_view]));

    rig.make_newer("Report late.txt", now - 1);
    rig.read_new_files();
    rig.wait("one bar more", |rig| rig.bars().len() == bars.len() + 1);
    rig.redraw();
    assert_eq!(rig.bars()[0].period, Period::Today);
    assert_eq!(rig.view(|view| view.focused_bar), Some(last));
    assert!(rig.is_in_strip(last), "after the answer");
}

#[gpui::test]
fn no_name_under_a_bar_is_cut_in_any_language(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-strip-names", &FEW_APPS, true, false, cx);
    rig.list_two_times();
    let december = |year| Period::Month { month: 12, year };
    let day_of_new = day_of(4_100_000_000);
    // Days after the one of `NEW`.
    let days = [
        (0, Period::Today),
        (1, Period::Yesterday),
        (3, Period::PastWeek),
        (23, december(None)),
        (100, december(Some(2099))),
    ];
    for language in &i18n::LANGUAGES {
        let code = language.code;
        rig.rig
            .window
            .update(|_, cx| cx.set_global(ShownLocale(code)));
        for (days, newest) in days {
            rig.set_noon(day_of_new + days);
            rig.redraw();
            rig.wait("the day", |rig| {
                rig.is_answered(None) && rig.bars().len() == 2
            });
            assert_eq!(rig.bars()[0].period, newest);
            for bar in rig.bars() {
                let name = bar.name(code);
                let needed = rig.rig.window.update(|window, cx| {
                    let font = gpui::font(cx.theme().font_family.clone());
                    toolcrab_ui::line_width(&name, font, px(tokens::TEXT_SMALL), window)
                });
                let button = rig.bounds(bar_id(bar.period, "")).expect("drawn");
                let drawn = rig.bounds(bar_id(bar.period, "-name")).expect("drawn");
                assert!(drawn.size.width >= px(needed - 1.0), "{code}: {name}");
                assert!(drawn.left() > button.left() && drawn.right() < button.right());
                assert!(button.size.width >= px(56.0), "{code}: {name}");
            }
            rig.strip();
        }
    }
}

#[gpui::test]
fn every_bar_has_one_width_in_the_middle_of_its_button(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-strip-widths", &FEW_APPS, true, false, cx);
    rig.list_two_times();
    let day_of_new = day_of(4_100_000_000);
    let (mut bars, mut buttons) = (Vec::new(), Vec::new());
    let mut measure = |rig: &mut FileRig, code: &str| {
        for bar in rig.bars() {
            let part = if bar.is_chosen { "-chosen" } else { "-bar" };
            let button = rig.bounds(bar_id(bar.period, "")).expect("drawn");
            let drawn = rig.bounds(bar_id(bar.period, part)).expect("drawn");
            let off = f32::from(drawn.center().x - button.center().x).abs();
            assert!(off <= 0.5, "{code}: {} is {off} off", bar.name(code));
            bars.push(drawn.size.width);
            buttons.push(button.size.width);
        }
    };
    for language in &i18n::LANGUAGES {
        let code = language.code;
        rig.rig
            .window
            .update(|_, cx| cx.set_global(ShownLocale(code)));
        // Past 7 days, a month and a month with its year, each beside a year.
        for days in [3, 23, 100] {
            rig.set_noon(day_of_new + days);
            rig.redraw();
            rig.wait("the day", |rig| {
                rig.is_answered(None) && rig.bars().len() == 2
            });
            measure(&mut rig, code);
        }
    }
    rig.click_drawn(bar_id(OF_2096, ""));
    rig.wait("the year", |rig| rig.is_answered(Some(OF_2096)));
    assert_eq!(rig.is_drawn_chosen(OF_2096), Some(true));
    measure(&mut rig, i18n::LANGUAGES.last().unwrap().code);

    let widest = buttons.iter().copied().fold(px(0.0), Pixels::max);
    assert!(buttons.contains(&px(56.0)) && widest > px(72.0), "{widest}");
    assert!(bars.iter().all(|width| *width == bars[0]), "{bars:?}");
}

#[gpui::test]
fn a_click_on_a_heading_of_time_lists_the_files_of_that_time_alone(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-narrow", &FEW_APPS, true, false, cx);
    rig.list_two_times();
    let newest = rig.newest();
    rig.click_drawn(format!("launcher-heading-{:?}", FileHeading::Best).leak());
    assert_eq!((rig.newest(), rig.only()), (newest, None), "no control");
    assert_eq!(rig.rig.window.debug_bounds(BACK), None);
    assert_eq!(rig.number(), Some(2));

    rig.rig.keys("down down");
    rig.narrow();
    assert_eq!(rig.newest(), newest + 1, "asked once");
    assert_eq!(rig.file_rows(), rows_of_2096());
    assert_eq!(rig.titles(), REPORTS);
    assert_eq!(rig.selected(), REPORTS[0]);
    assert_eq!(rig.number(), Some(2));
    assert!(rig.rig.field_focused());
    rig.click_drawn(heading_id(OF_2096));
    assert_eq!(rig.newest(), newest + 1, "nothing more to choose");

    rig.click_drawn(BACK);
    assert_eq!(rig.newest(), newest + 2);
    rig.wait_all_times();
    assert_eq!(rig.selected(), NEW);
    assert!(rig.rig.field_focused());
    assert!(rig.rig.launched().is_empty() && rig.called(FileCall::Look).is_empty());
}

#[gpui::test]
fn the_files_of_a_time_are_held_for_a_moment_in_both_ways(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-narrow-hold", &FEW_APPS, true, false, cx);
    rig.list_two_times();
    for (id, only) in [(heading_id(OF_2096), Some(OF_2096)), (BACK, None)] {
        rig.click_drawn(id);
        rig.try_first_row();
        assert_eq!((rig.only(), rig.is_opening()), (only, false), "{only:?}");
        rig.wait("the answer", |rig| rig.is_answered(only));
        rig.rig.advance(OPEN_GUARD);
    }
    assert!(rig.called(FileCall::Look).is_empty(), "no file opened");

    rig.narrow();
    rig.rig.advance(OPEN_GUARD);
    rig.rig.keys("enter");
    rig.wait("Enter", |rig| !rig.called(FileCall::Open).is_empty());
    assert_eq!(rig.called(FileCall::Open), [REPORTS[0]]);
}

#[gpui::test]
fn a_double_click_on_a_heading_does_one_step(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-narrow-twice", &FEW_APPS, true, false, cx);
    rig.list_two_times();
    for (id, only) in [(heading_id(OF_2096), Some(OF_2096)), (BACK, None)] {
        let at = rig.rig.window.debug_bounds(id).expect("drawn").center();
        rig.rig.click(at.x.into(), at.y.into());
        let back = rig.rig.window.debug_bounds(BACK).filter(|_| only.is_some());
        let second = back.map_or(at, |back| back.center());
        rig.rig.click_number(2, second.x.into(), second.y.into());
        assert_eq!(rig.only(), only);
        rig.wait("the answer", |rig| rig.is_answered(only));
    }
}

#[gpui::test]
fn until_the_answer_comes_the_last_one_stands_in_both_ways(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-stand-in", &FEW_APPS, true, false, cx);
    rig.list_two_times();
    let all = rig.file_rows();
    let narrow = |view: &mut LauncherSection, window: &mut Window, cx: &mut Context<_>| {
        view.show_only(Some(OF_2096), window, cx)
    };
    let back = |view: &mut LauncherSection, window: &mut Window, cx: &mut Context<_>| {
        view.show_only(None, window, cx)
    };
    rig.hold_back(Some(OF_2096), narrow);
    assert_eq!(rig.file_rows(), rows_of_2096());
    assert_eq!(
        (rig.titles(), rig.number()),
        (REPORTS.map(String::from).to_vec(), Some(2))
    );
    // The late answer is for one time, and all are wanted.
    rig.hold_back(None, back);
    assert_eq!(rig.file_rows(), all);
    assert_eq!(rig.titles().len(), 3);
    rig.let_through();
    rig.wait_all_times();

    rig.narrow();
    rig.hold_back(None, back);
    assert_eq!(rig.file_rows(), rows_of_2096());
    assert_eq!(
        (rig.titles(), rig.number()),
        (REPORTS.map(String::from).to_vec(), Some(2))
    );
    assert_eq!(rig.rig.window.debug_bounds(BACK), None);
    // The late answer is for all times, and one is wanted.
    rig.hold_back(Some(OF_2096), narrow);
    assert_eq!(rig.file_rows(), rows_of_2096());
    rig.hold_back(None, back);
    rig.let_through();
    rig.wait_all_times();
    assert!(rig.holds(REPORTS[1]), "it came by itself");
}

#[gpui::test]
fn escape_a_text_a_chip_and_an_opening_lead_back_to_all_times(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-back", &FEW_APPS, true, false, cx);
    rig.list_two_times();
    let query = |rig: &mut FileRig| rig.view(|view| view.query.clone());

    rig.narrow();
    rig.rig.keys("escape");
    assert_eq!((rig.only(), query(&mut rig).as_str()), (None, "report"));
    assert!(!rig.titles().is_empty(), "no blank list");
    rig.wait_all_times();
    assert_eq!(rig.rig.panels_closed(), 0);

    rig.narrow();
    let newest = rig.newest();
    rig.rig.window.simulate_input("s");
    assert_eq!((rig.only(), rig.newest()), (None, newest + 1));
    rig.wait("the answer", |rig| rig.is_answered(None));
    rig.rig.keys("backspace");
    rig.wait_all_times();

    rig.narrow();
    rig.rig.click_chip(Filter::All);
    assert_eq!(rig.only(), None);
    rig.wait("the answer", |rig| rig.is_answered(None));
    assert!(rig.titles().contains(&NEW.to_string()));
    let all_times = Row::FileHeading(FileHeading::Best);
    assert!(rig.file_rows().contains(&all_times), "under All too");
    rig.rig.click_chip(Filter::Files);
    rig.wait_all_times();

    rig.narrow();
    rig.rig.reopen();
    assert_eq!((rig.only(), rig.rig.filter()), (None, Filter::All));
    rig.wait("the answer", |rig| rig.is_answered(None));
    rig.rig.click_chip(Filter::Files);
    rig.wait_all_times();

    rig.narrow();
    rig.rig.keys("escape escape");
    assert_eq!((rig.only(), query(&mut rig).as_str()), (None, ""));
}

#[gpui::test]
fn a_new_day_leads_back_to_all_times_and_asks_once(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-narrow-day", &FEW_APPS, true, false, cx);
    rig.list_two_times();
    rig.narrow();
    let newest = rig.newest();
    rig.redraw();
    assert_eq!((rig.newest(), rig.only()), (newest, Some(OF_2096)));
    rig.set_days(1258);
    rig.redraw();
    assert_eq!((rig.newest(), rig.only()), (newest + 1, None));
    // The answer may be there already.
    assert!(rig.titles().ends_with(&REPORTS.map(String::from)));
    rig.wait_all_times();
    rig.redraw();
    assert_eq!(rig.newest(), newest + 1, "asked once");

    // A click on a heading drawn the day before.
    rig.set_days(1259);
    let view = rig.rig.view.clone();
    rig.rig.window.update(|window, cx| {
        view.update(cx, |view, cx| view.show_only(Some(OF_2096), window, cx));
    });
    assert_eq!(rig.only(), None);
}

#[gpui::test]
fn the_search_turned_off_leads_back_to_all_times(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-narrow-off", &FEW_APPS, true, false, cx);
    let docs = rig.dir.join("docs");
    rig.list_two_times();
    rig.narrow();
    rig.set(false, &[&docs]);
    assert_eq!(rig.only(), None);
    rig.wait("the line", |rig| {
        rig.rig.line() == Some(StateLine::FilesOff)
    });
}

#[gpui::test]
fn a_time_whose_last_file_went_keeps_its_way_back(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-narrow-gone", &FEW_APPS, true, false, cx);
    rig.list_two_times();
    rig.narrow();
    for file in REPORTS {
        rig.search.forget(&rig.dir.join("docs").join(file));
    }
    let heading = Row::FileHeading(FileHeading::Time(OF_2096));
    let line = Row::State(StateLine::NoMatch(Filter::Files));
    let rows = [heading, line, Row::Searched { lines: 1 }];
    rig.wait("the line", |rig| rig.file_rows() == rows);
    rig.click_drawn(BACK);
    assert_eq!(rig.only(), None);
}

/// Checks that the section is as high as it says, down to the weak app, which is its last row.
#[track_caller]
fn assert_all_drawn(rig: &mut FileRig, at: &str) {
    rig.redraw();
    let height = rig.view(|view| view.height());
    let last = rig.rig.window.debug_bounds("launcher-WeakMatches-weak");
    assert_eq!(last.expect("drawn").bottom(), px(height), "{at}");
}

#[gpui::test]
fn under_all_a_time_narrows_the_files_and_leads_back_beside_the_apps(cx: &mut TestAppContext) {
    for (shown, width) in [(Presentation::Window, 308.0), (Presentation::Centre, 616.0)] {
        let name = format!("launcher-files-narrow-all-{width}");
        let mut rig = FileRig::open_as(&name, &FEW_APPS, true, false, shown, cx);
        rig.rig.window.simulate_resize(size(px(width), px(900.0)));
        rig.list_two_times();
        rig.rig.click_chip(Filter::All);
        let all = ["Reports", NEW, REPORTS[0], REPORTS[1], "Red pepper port"];
        let wait_all = |rig: &mut FileRig| {
            rig.wait("all times", |rig| {
                rig.is_answered(None) && rig.titles() == all
            });
        };
        wait_all(&mut rig);
        assert_all_drawn(&mut rig, "all times");
        rig.rig.keys("down");
        assert_eq!(rig.selected(), NEW);
        rig.rig.keys("up");
        assert_eq!(rig.selected(), "Reports");
        let strip = rig.bounds(STRIP).expect("drawn");
        let best = rig.bounds("launcher-heading-Best-name").expect("drawn");
        assert_eq!(strip.size.height, px(logic::STRIP_HEIGHT));
        let to_heading = best.center().y - px(logic::HEADING_HEIGHT / 2.0) - strip.bottom();
        assert!(to_heading.abs() <= px(1.0), "right above the first heading");
        let app = rig.rig.window.debug_bounds("launcher-Matches-good");
        assert!(app.expect("drawn").bottom() < strip.top());

        let (bar, heading) = (bar_id(OF_2096, ""), heading_id(OF_2096));
        for (narrow, back) in [(heading, BACK), (bar, "escape"), (bar, bar), (bar, BACK)] {
            rig.click_drawn(narrow);
            rig.wait("one time", |rig| rig.is_answered(Some(OF_2096)));
            assert_eq!(rig.titles(), ["Reports", REPORTS[0], REPORTS[1], all[4]]);
            assert_eq!(rig.is_drawn_chosen(OF_2096), Some(true));
            assert_eq!(rig.bounds(STRIP), Some(strip), "stays in its place");
            assert_all_drawn(&mut rig, "one time");
            match back {
                "escape" => rig.rig.keys("escape"),
                _ => rig.click_drawn(back),
            }
            assert_eq!(rig.only(), None);
            assert_eq!(rig.view(|view| view.query.clone()), "report");
            wait_all(&mut rig);
        }

        rig.narrow();
        for file in REPORTS {
            rig.search.forget(&rig.dir.join("docs").join(file));
        }
        let mut expected = apps_in_rows(&mut rig, 2);
        expected.extend([
            Row::Heading(Group::Files),
            Row::Strip,
            Row::FileHeading(FileHeading::Time(OF_2096)),
        ]);
        expected.extend(NO_FILE);
        rig.wait("no file", |rig| rig.file_rows() == expected);
        assert_eq!(rig.titles(), ["Reports", all[4]]);
        rig.wait_searched_under(Filter::Files, "Files searched in: docs");
        rig.click_drawn(BACK);
        assert_eq!(rig.only(), None);
    }
}

/// The end of the list under All when apps are listed and no file is found.
const NO_FILE: [Row; 2] = [
    Row::State(StateLine::NoMatch(Filter::Files)),
    Row::Searched { lines: 1 },
];

/// The rows of `count` apps that stand together.
fn apps_in_rows(rig: &mut FileRig, count: usize) -> Vec<Row> {
    let columns = rig.view(|view| view.columns);
    let starts = (0..count).step_by(columns);
    starts
        .map(|start| Row::Tiles(start..(start + columns).min(count)))
        .collect()
}

/// 40 apps that match "report" well.
fn many_apps() -> Vec<(&'static str, &'static str)> {
    let title = |number| -> &'static str { format!("Reports {number}").leak() };
    (10..50)
        .map(|number| (title(number), title(number)))
        .collect()
}

/// Checks that `file` is selected and in view, with all that stands above the files.
#[track_caller]
fn assert_shown_selected(rig: &mut FileRig, file: &str) {
    rig.redraw();
    assert_eq!(rig.selected(), file);
    let chips = rig.view(|view| view.chip_rows) as f32 * (logic::CHIP_HEIGHT + tokens::GAP);
    let list_top = px(logic::SEARCH_HEIGHT + tokens::GAP + chips);
    let strip = rig.bounds(STRIP).expect("drawn");
    assert!(strip.top() - px(logic::HEADING_HEIGHT) >= list_top);
    let bottom = rig
        .rig
        .window
        .update(|window, _| window.viewport_size().height);
    let file = rig.drawn(file, "").expect("drawn");
    assert!(file.top() >= strip.bottom() && file.bottom() <= bottom);
}

#[gpui::test]
fn under_all_a_narrowed_time_selects_and_shows_its_first_file(cx: &mut TestAppContext) {
    let apps = many_apps();
    for (shown, width) in [(Presentation::Window, 308.0), (Presentation::Centre, 616.0)] {
        for id in [bar_id(OF_2096, ""), heading_id(OF_2096)] {
            let name = format!("launcher-files-select-{width}-{}", id.contains("strip"));
            let mut rig = FileRig::open_as(&name, &apps, true, false, shown, cx);
            rig.rig.window.simulate_resize(size(px(width), px(400.0)));
            rig.list_two_times();
            rig.rig.click_chip(Filter::All);
            rig.wait("all", |rig| {
                rig.is_answered(None) && rig.titles().len() == 43
            });
            let first = rig.titles()[0].clone();
            assert_eq!((rig.selected(), rig.bounds(STRIP)), (first.clone(), None));
            rig.rig.keys(&["down"; 43].join(" "));
            assert_eq!(rig.selected(), REPORTS[1]);
            rig.rig.advance(OPEN_GUARD);

            rig.click_drawn(id);
            assert_shown_selected(&mut rig, REPORTS[0]);
            rig.wait("one time", |rig| rig.is_answered(Some(OF_2096)));
            assert_shown_selected(&mut rig, REPORTS[0]);
            rig.click_drawn(BACK);
            assert_eq!(rig.selected(), first, "the way back goes to the top");
            assert_eq!(rig.bounds(STRIP), None);

            rig.wait("all", |rig| {
                rig.is_answered(None) && rig.titles().len() == 43
            });
            rig.rig.keys(&["down"; 43].join(" "));
            rig.click_drawn(id);
            rig.wait("one time", |rig| rig.is_answered(Some(OF_2096)));
            rig.rig.keys("enter");
            assert!(rig.called(FileCall::Look).is_empty(), "held");
            rig.rig.advance(OPEN_GUARD);
            rig.rig.keys("enter");
            rig.wait("the file", |rig| rig.called(FileCall::Open) == REPORTS[..1]);
            assert!(rig.rig.launched().is_empty());
        }
    }
}

#[gpui::test]
fn under_all_files_that_come_with_the_answer_are_selected_unless_the_user_moved(
    cx: &mut TestAppContext,
) {
    let mut rig = FileRig::open("launcher-files-select-late", &many_apps(), true, false, cx);
    rig.rig.window.simulate_resize(size(px(308.0), px(400.0)));
    for number in 0..MAX_HITS as u64 {
        rig.make_newer(&format!("Report {number}.txt"), number);
    }
    rig.refresh_folders();
    rig.settle_disk();
    rig.set_days(1257);
    rig.rig.window.simulate_input("report");
    let count = 40 + MAX_HITS;
    rig.wait("all", |rig| {
        rig.is_answered(None) && rig.titles().len() == count
    });
    rig.settle();
    let first = rig.titles()[0].clone();
    for has_moved in [false, true] {
        rig.hold_back(Some(OF_2096), |view, window, cx| {
            view.show_only(Some(OF_2096), window, cx)
        });
        assert_eq!((rig.selected(), rig.titles().len()), (first.clone(), 40));
        if has_moved {
            rig.rig.keys("right");
        }
        let selected = rig.selected();
        rig.let_through();
        rig.wait("one time", |rig| rig.is_answered(Some(OF_2096)));
        match has_moved {
            true => assert_eq!(rig.selected(), selected),
            false => assert_shown_selected(&mut rig, REPORTS[0]),
        }
        rig.rig.keys("escape");
        rig.wait("all", |rig| {
            rig.is_answered(None) && rig.titles().len() == count
        });
    }
}

/// One app that matches "report" well, and 40 that match it weakly: they stand below the files.
fn apps_below() -> Vec<(&'static str, &'static str)> {
    let title = |number| -> &'static str { format!("Red pepper port {number}").leak() };
    let weak = (10..50).map(|number| (title(number), title(number)));
    [("good", "Reports")].into_iter().chain(weak).collect()
}

impl FileRig {
    /// Lists all that matches "report" under All, in a window of this size: as many newer files as
    /// an answer has, so none of `OF_2096` is held.
    fn list_without_2096(&mut self, width: f32, height: f32) {
        let window = size(px(width), px(height));
        self.rig.window.simulate_resize(window);
        for number in 0..MAX_HITS as u64 {
            self.make_newer(&format!("Report {number}.txt"), number);
        }
        self.refresh_folders();
        self.settle_disk();
        self.set_days(1257);
        self.rig.window.simulate_input("report");
        self.wait("all", |rig| {
            let files = rig.view(|view| view.tiles.iter().filter(|tile| tile.is_file()).count());
            rig.is_answered(None) && files == MAX_HITS
        });
        self.settle();
        self.rig.advance(OPEN_GUARD);
    }

    /// Turns the wheel over the row of the strip; `y` below 0 moves the list up.
    fn wheel_over_strip(&mut self, x: f32, y: f32) {
        let position = self.bounds(STRIP).expect("drawn").center();
        self.rig.window.simulate_event(gpui::ScrollEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(x), px(y))),
            ..Default::default()
        });
        self.redraw();
    }

    /// Asks for the files of `OF_2096` and holds the answer back.
    fn narrow_held_back(&mut self) {
        self.hold_back(Some(OF_2096), |view, window, cx| {
            view.show_only(Some(OF_2096), window, cx)
        });
        self.redraw();
        assert!(!self.view(|view| view.tiles.iter().any(Tile::is_file)));
    }

    fn strip_top(&mut self) -> Option<Pixels> {
        self.redraw();
        self.bounds(STRIP).map(|strip| strip.top())
    }
}

#[gpui::test]
fn under_all_a_bar_whose_first_file_is_in_view_moves_no_row(cx: &mut TestAppContext) {
    for scrolled in [0.0, 20.0, 60.0] {
        let name = format!("launcher-files-still-{scrolled}");
        let shown = Presentation::Centre;
        let mut rig = FileRig::open_as(&name, &apps_below(), true, false, shown, cx);
        rig.rig.window.simulate_resize(size(px(616.0), px(450.0)));
        rig.list_two_times();
        rig.rig.click_chip(Filter::All);
        rig.wait("all", |rig| {
            rig.is_answered(None) && rig.titles().len() == 44
        });
        rig.settle();
        rig.rig.advance(OPEN_GUARD);
        let at_top = rig.strip_top().expect("drawn");
        rig.wheel_over_strip(0.0, -scrolled);
        let before = rig.strip_top();
        assert_eq!(before, Some(at_top - px(scrolled)));
        rig.click_drawn(bar_id(OF_2096, ""));
        assert_eq!(rig.strip_top(), before, "{scrolled}: the click");
        rig.wait("one time", |rig| rig.is_answered(Some(OF_2096)));
        assert_eq!(rig.strip_top(), before, "{scrolled}: the answer");
        assert_eq!(rig.selected(), REPORTS[0]);
        assert!(rig.drawn(REPORTS[0], "").is_some());
    }
}

#[gpui::test]
fn under_all_a_time_without_a_held_file_moves_the_list_at_most_once(cx: &mut TestAppContext) {
    for (height, moves) in [(450.0, false), (250.0, true)] {
        let name = format!("launcher-files-once-{height}");
        let shown = Presentation::Centre;
        let mut rig = FileRig::open_as(&name, &apps_below(), true, false, shown, cx);
        rig.list_without_2096(616.0, height);
        rig.wheel_over_strip(0.0, -20.0);
        let before = rig.strip_top();
        rig.narrow_held_back();
        assert_eq!(rig.strip_top(), before, "{height}: the click");
        rig.let_through();
        let after = rig.strip_top();
        assert_eq!(after != before, moves, "{height}: the answer");
        assert_shown_selected_below_strip(&mut rig, REPORTS[0]);
        rig.settle();
        assert_eq!(rig.strip_top(), after, "{height}: once");
    }
}

/// Checks that `file` is selected and in view, and the strip above it.
#[track_caller]
fn assert_shown_selected_below_strip(rig: &mut FileRig, file: &str) {
    assert_eq!(rig.selected(), file);
    let strip = rig.bounds(STRIP).expect("drawn");
    let file = rig.drawn(file, "").expect("drawn");
    let bottom = rig
        .rig
        .window
        .update(|window, _| window.viewport_size().height);
    assert!(file.top() >= strip.bottom() && file.bottom() <= bottom);
}

#[gpui::test]
fn under_all_a_surface_that_grows_with_the_answer_shows_the_name_and_the_strip(
    cx: &mut TestAppContext,
) {
    const MOST: f32 = 400.0;
    let mut rig = FileRig::open("launcher-files-grows", &FEW_APPS[2..], true, false, cx);
    for number in 1..20 {
        rig.make_at(
            &format!("Report b{number}.txt"),
            3_999_999_000 - 60 * number,
        );
    }
    rig.list_without_2096(308.0, MOST);
    let fit = |rig: &mut FileRig| {
        let height = rig.view(|view| view.height()).min(MOST);
        rig.rig.window.simulate_resize(size(px(308.0), px(height)));
        rig.redraw();
        height
    };
    rig.narrow_held_back();
    assert!(fit(&mut rig) < MOST);
    rig.let_through();
    assert_eq!(fit(&mut rig), MOST);
    assert_shown_selected(&mut rig, REPORTS[0]);
}

#[gpui::test]
fn under_all_a_turn_of_the_wheel_before_the_answer_is_kept(cx: &mut TestAppContext) {
    let shown = Presentation::Centre;
    let mut rig = FileRig::open_as("launcher-files-turn", &apps_below(), true, false, shown, cx);
    rig.list_without_2096(616.0, 250.0);
    let before = rig.strip_top().expect("drawn");
    rig.narrow_held_back();
    rig.wheel_over_strip(0.0, -10.0);
    assert_eq!(rig.strip_top(), Some(before - px(10.0)));
    rig.let_through();
    assert_eq!(rig.strip_top(), Some(before - px(10.0)));
    assert_eq!(rig.selected(), REPORTS[0]);
}

#[gpui::test]
fn a_new_opening_has_the_strip_at_its_start(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-strip-opening", &FEW_APPS, true, false, cx);
    rig.rig.window.simulate_resize(size(px(616.0), px(500.0)));
    rig.make_in_years(2070..2096);
    rig.list_many_times(28);
    rig.rig.click_chip(Filter::All);
    rig.wait("all", |rig| {
        rig.is_answered(None) && rig.titles().len() == 31
    });
    rig.settle();
    let bar = bar_id(rig.bars()[0].period, "");
    let start = rig.bounds(bar);
    rig.wheel_over_strip(-90.0, 0.0);
    assert_ne!(rig.bounds(bar), start);
    rig.rig.reopen();
    rig.wait("all", |rig| rig.is_answered(None));
    rig.redraw();
    assert_eq!(rig.bounds(bar), start);
}

#[gpui::test]
fn under_all_an_answer_that_moves_the_list_holds_the_apps(cx: &mut TestAppContext) {
    let shown = Presentation::Centre;
    let mut rig = FileRig::open_as("launcher-files-moved", &many_apps(), true, false, shown, cx);
    rig.list_without_2096(616.0, 450.0);
    rig.rig.keys(&["down"; 40].join(" "));
    rig.narrow_held_back();
    rig.rig.advance(OPEN_GUARD);
    let app_at = |rig: &mut FileRig, at: Point<Pixels>| {
        rig.titles().into_iter().find(|title| {
            let id = format!("launcher-Matches-{title}").leak();
            rig.bounds(id).is_some_and(|app| app.contains(&at))
        })
    };
    let aimed = gpui::point(px(300.0), px(150.0));
    let before = app_at(&mut rig, aimed).expect("an app");
    rig.let_through();
    rig.redraw();
    let after = app_at(&mut rig, aimed).expect("an app");
    assert_ne!(after, before, "the list moved");
    rig.click_at(aimed);
    assert!(rig.rig.launched().is_empty());
}

#[gpui::test]
fn under_all_the_wheel_over_the_strip_moves_the_list_or_the_bars(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-strip-wheel", &FEW_APPS, true, false, cx);
    rig.rig.window.simulate_resize(size(px(616.0), px(500.0)));
    rig.make_in_years(2070..2096);
    rig.list_many_times(28);
    rig.rig.click_chip(Filter::All);
    rig.wait("all", |rig| {
        rig.is_answered(None) && rig.titles().len() == 31
    });
    rig.settle();
    let bar = bar_id(rig.bars()[0].period, "");
    let mut before = rig.bounds(bar).expect("drawn").origin;
    let pixels = |x: f32, y: f32| gpui::ScrollDelta::Pixels(gpui::point(px(x), px(y)));
    let lines = |y| gpui::ScrollDelta::Lines(gpui::point(0.0, y));
    // Up at the top of the list moves nothing, also no bar.
    for (delta, moves_list, moves_bars) in [
        (pixels(-90.0, 0.0), false, true),
        (pixels(0.0, 20.0), false, false),
        (lines(1.0), false, false),
        (pixels(0.0, -20.0), true, false),
        (lines(-1.0), true, false),
    ] {
        let position = rig.bounds(STRIP).expect("drawn").center();
        rig.rig.window.simulate_event(gpui::ScrollEvent {
            position,
            delta,
            ..Default::default()
        });
        rig.redraw();
        let after = rig.bounds(bar).expect("drawn").origin;
        assert_eq!(after.y != before.y, moves_list, "{delta:?}");
        assert_eq!(after.x != before.x, moves_bars, "{delta:?}");
        before = after;
    }
}

#[gpui::test]
fn under_all_a_bar_with_the_keyboard_that_leaves_the_view_or_the_list_loses_no_key(
    cx: &mut TestAppContext,
) {
    let mut rig = FileRig::open("launcher-strip-focus-all", &FEW_APPS, true, false, cx);
    let docs = rig.dir.join("docs");
    rig.rig.window.simulate_resize(size(px(616.0), px(500.0)));
    for number in 10..50 {
        rig.make_newer(&format!("Report {number}.txt"), number);
    }
    rig.refresh_folders();
    rig.settle_disk();
    rig.set_days(1257);
    rig.rig.window.simulate_input("report");
    rig.wait("the files", |rig| rig.titles().len() == 44);
    rig.settle();
    let has_bar = |rig: &mut FileRig| {
        let view = rig.rig.view.clone();
        rig.rig.window.update(|window, cx| {
            let bars = &view.read(cx).bar_focus;
            bars.iter().any(|(_, focus)| focus.is_focused(window))
        })
    };
    let tabs = (0..10).take_while(|_| {
        rig.rig.keys("tab");
        !has_bar(&mut rig)
    });
    assert!(tabs.count() < 10, "a bar is reached");
    rig.rig.keys(&["down"; 43].join(" "));
    let last = rig.titles().pop().unwrap();
    assert_eq!(rig.selected(), last, "every key came");
    assert!(has_bar(&mut rig));
    let past_bars = "tab ".repeat(rig.bars().len());
    rig.rig.keys(&past_bars);
    assert!(rig.rig.field_focused(), "out of view the bars come last");

    rig.rig.keys("escape");
    rig.rig.window.simulate_input("report");
    rig.wait("the files", |rig| rig.titles().len() == 44);
    rig.settle();
    while !has_bar(&mut rig) {
        rig.rig.keys("tab");
    }
    rig.set(false, &[&docs]);
    rig.redraw();
    assert_eq!(rig.bounds(STRIP), None, "no search");
    assert!(rig.rig.field_focused());
}

#[gpui::test]
fn up_to_the_first_file_shows_its_headings_when_no_app_is_listed(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-up", &FEW_APPS[2..], true, false, cx);
    for number in 10..40 {
        rig.make_newer(&format!("Report {number}.txt"), number);
    }
    rig.refresh_folders();
    rig.settle_disk();
    rig.rig.window.simulate_input("report");
    rig.wait("the files", |rig| rig.titles().len() == 32);
    rig.settle();
    let first = rig.titles()[0].clone();
    let place = rig.drawn(&first, "").expect("drawn");
    rig.rig.keys(&["down"; 31].join(" "));
    assert_ne!(rig.drawn(&first, ""), Some(place), "scrolled");
    rig.rig.keys(&["up"; 31].join(" "));
    assert_eq!(rig.selected(), first);
    assert_eq!(rig.drawn(&first, ""), Some(place));
}

#[gpui::test]
fn files_that_match_weakly_under_all_ask_for_no_fresh_look(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-weak", &FEW_APPS, true, false, cx);
    rig.rig.window.simulate_input("repotr");
    rig.wait("the files", |rig| {
        rig.is_answered(None)
            && REPORTS
                .iter()
                .all(|file| rig.titles().contains(&file.to_string()))
    });
    let weak = |tile: &Tile| tile.is_file() && tile.group == Group::WeakFiles;
    assert_eq!(
        rig.view(|view| view.tiles.iter().filter(|t| weak(t)).count()),
        2
    );
    rig.settle();
    let looked = rig.view(|view| (view.wants_look(), view.looked_at.is_some()));
    assert_eq!(looked, (false, false));
}

#[gpui::test]
fn enter_and_space_on_a_heading_do_what_a_click_does(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-narrow-keys", &FEW_APPS, true, false, cx);
    rig.list_two_times();
    // "Best match" is no stop.
    let to_heading = &rig.tabs_to_heading();
    for key in ["enter", "space"] {
        rig.rig.keys(to_heading);
        assert!(!rig.rig.field_focused());
        rig.rig.keys("down down up");
        assert_eq!(rig.selected(), REPORTS[0], "the arrows stay with the files");
        rig.rig.keys(key);
        assert_eq!(rig.only(), Some(OF_2096), "{key}");
        rig.wait("one time", |rig| rig.is_answered(Some(OF_2096)));
        assert_eq!(rig.selected(), REPORTS[0]);
        rig.rig.keys("down");
        assert_eq!(rig.selected(), REPORTS[1], "the keys go on in the section");

        rig.rig.keys(to_heading);
        rig.rig.keys(key);
        assert_eq!(rig.only(), None, "{key}: the control back");
        rig.wait_all_times();
    }
    assert!(rig.called(FileCall::Look).is_empty(), "no file opened");
}

#[gpui::test]
fn a_heading_with_the_keyboard_that_leaves_the_view_or_the_list_loses_no_key(
    cx: &mut TestAppContext,
) {
    let mut rig = FileRig::open("launcher-files-heading-focus", &FEW_APPS, true, false, cx);
    for number in 10..50 {
        rig.make_newer(&format!("Report {number}.txt"), number);
    }
    rig.refresh_folders();
    rig.settle_disk();
    rig.set_days(1257);
    rig.rig.click_chip(Filter::Files);
    rig.rig.window.simulate_input("report");
    rig.wait("the files", |rig| rig.titles().len() == 42);
    rig.settle();
    let to_heading = rig.tabs_to_heading();
    rig.rig.keys(&to_heading);
    let downs = ["down"; 41].join(" ");
    rig.rig.keys(&downs);
    let last = rig.titles().pop().unwrap();
    assert_eq!(rig.selected(), last, "every key came");
    assert!(!rig.rig.field_focused());

    // On this day all the headings are other ones.
    rig.set_days(1257 + 800);
    rig.redraw();
    let december = Period::Month {
        month: 12,
        year: Some(2099),
    };
    rig.wait("the new day", |rig| {
        let gone = Row::FileHeading(FileHeading::Time(december));
        !rig.file_rows().contains(&gone)
    });
    rig.redraw();
    assert!(rig.rig.field_focused());
}

#[gpui::test]
fn a_heading_with_its_way_back_keeps_its_height_in_every_language(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-back-height", &FEW_APPS, true, false, cx);
    rig.list_two_times();
    rig.narrow();
    let id = heading_id(OF_2096);
    let part = |name: &str| -> &'static str { format!("{id}{name}").leak() };
    let (name, count) = (part("-name"), part("-count"));
    for language in &i18n::LANGUAGES {
        for width in [308.0, 80.0] {
            let at = format!("{} at {width}", language.code);
            rig.rig.window.update(|window, cx| {
                cx.set_global(ShownLocale(language.code));
                window.refresh();
            });
            rig.rig.window.simulate_resize(size(px(width), px(700.0)));
            rig.rig.window.run_until_parked();
            rig.redraw();
            let mut drawn = |id| rig.rig.window.debug_bounds(id).expect("drawn");
            let (whole, back) = (drawn(id), drawn(BACK));
            let (name, count) = (drawn(name), drawn(count));
            let height = px(logic::HEADING_HEIGHT);
            assert_eq!(whole.size, size(px(width), height), "{at}");
            assert!(
                back.left() >= whole.left() && back.right() < name.left(),
                "{at}"
            );
            assert!(
                name.right() < count.left() && count.right() <= whole.right(),
                "{at}"
            );
            for part in [back, name, count] {
                let is_inside = part.top() >= whole.top() && part.bottom() <= whole.bottom();
                assert!(is_inside, "{at}: {part:?}");
            }
        }
    }
}

#[test]
fn the_controls_of_the_times_have_their_names_in_every_language() {
    for language in &i18n::LANGUAGES {
        let back = super::super::files::all_times_label(language.code);
        let only = super::super::files::only_these_label("Name, 124", language.code);
        for name in [&back, &only] {
            let is_text = !name.trim().is_empty() && !name.contains(['%', '_']);
            assert!(is_text, "{}: {name:?}", language.code);
        }
        let more = only.strip_prefix("Name, 124").expect("the name first");
        assert!(more.chars().count() > 3, "{}: {only:?}", language.code);
        if language.code != "en" {
            assert_ne!(back, super::super::files::all_times_label("en"));
            assert_ne!(
                only,
                super::super::files::only_these_label("Name, 124", "en")
            );
        }
    }
    let only = super::super::files::only_these_label("December, 124", "en");
    assert_eq!(only, "December, 124. Show only these");
}

/// The number of files [`FileRig::list_mass`] makes.
const MASS: usize = 24;

/// The file `name` of the folder `clone` as [`FileRig::called`] gives it.
fn in_clone(name: &str) -> String {
    Path::new("clone").join(name).to_str().unwrap().into()
}

impl FileRig {
    /// Makes `MASS` files of one minute in the folder `name` of the chosen one, lists them under
    /// the chip `Files` and gives the name of the file their row shows.
    #[track_caller]
    fn list_mass(&mut self, name: &str) -> String {
        std::fs::create_dir_all(self.dir.join("docs").join(name)).unwrap();
        for number in 0..MASS {
            self.make_newest(&format!("{name}/Report {number}.png"));
        }
        self.refresh_folders();
        self.settle_disk();
        self.rig.click_chip(Filter::Files);
        self.rig.window.simulate_input("report");
        self.wait("the mass", |rig| {
            rig.is_answered(None) && rig.mass().is_some()
        });
        self.settle();
        self.rig.advance(OPEN_GUARD);
        assert_eq!(self.titles().len(), 1 + REPORTS.len());
        self.mass().unwrap()
    }

    /// The name of the file whose row is drawn as a mass.
    fn mass(&mut self) -> Option<String> {
        self.view(|view| {
            let tile = view.tiles.iter().find(|tile| tile.mass().is_some())?;
            assert_eq!(tile.mass().unwrap().count, MASS);
            Some(tile.title.clone())
        })
    }

    fn mark_in_cloud(&mut self, name: &str) {
        let view = self.rig.view.clone();
        view.update(&mut self.rig.window, |view, cx| {
            let tile = view.tiles.iter_mut().find(|tile| tile.title == name);
            if let TileKind::File(file) = &mut tile.expect("listed").kind {
                Arc::make_mut(file).is_cloud_only = true;
            }
            cx.notify();
        });
        self.rig.window.run_until_parked();
    }
}

#[gpui::test]
fn a_mass_of_files_has_its_number_and_no_cloud_also_under_all(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-mass", &FEW_APPS, true, false, cx);
    let best = rig.list_mass("clone");
    rig.mark_in_cloud(&best);
    let number = rig.drawn(&best, "-note").expect("drawn");
    let folder = rig.drawn(&best, "-folder").expect("drawn");
    assert!(number.right() < folder.left() && number.top() == folder.top());
    assert_eq!(rig.drawn(&best, "-cloud"), None);
    assert!(rig.drawn(&best, "-reveal").is_some());
    assert_eq!(rig.drawn(REPORTS[0], "-note"), None);

    rig.rig.click_chip(Filter::All);
    rig.wait("all matches", |rig| {
        let titles = rig.titles();
        let has_both = titles.contains(&"Reports".into()) && titles.contains(&best);
        rig.is_answered(None) && has_both
    });
    assert_eq!(rig.mass(), Some(best.clone()));
    rig.mark_in_cloud(&best);
    assert!(rig.drawn(&best, "-note").is_some());
    assert_eq!(rig.drawn(&best, "-cloud"), None);

    let newest = rig.newest();
    rig.click_file(&best);
    assert_eq!(rig.chosen(), Some(("clone".into(), MASS)));
    assert_eq!(rig.newest(), newest + 1, "asked once");
    rig.wait_spread();
    let titles = rig.titles();
    assert_eq!((titles.len(), titles[0].as_str()), (MASS + 2, "Reports"));
    assert_eq!(rig.selected(), titles[1]);
    assert_eq!(titles[MASS + 1], "Red pepper port");
    rig.click_drawn(MASS_BACK);
    assert_eq!(rig.chosen(), None);
    rig.wait("the mass again", |rig| {
        rig.is_answered(None) && rig.mass().is_some()
    });
}

#[gpui::test]
fn a_mass_of_files_keeps_its_height_and_its_number_in_every_language(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-mass-height", &FEW_APPS, true, false, cx);
    let best = rig.list_mass("long folder ".repeat(12).trim());
    for language in &i18n::LANGUAGES {
        let mut widths = Vec::new();
        for (layout, width) in [
            (Layout::Grid, 1600.0),
            (Layout::Grid, 308.0),
            (Layout::List, 308.0),
            (Layout::Grid, 80.0),
        ] {
            let at = format!("{} in {layout:?} at {width}", language.code);
            let view = rig.rig.view.clone();
            view.update(&mut rig.rig.window, |view, cx| {
                view.layout = layout;
                cx.set_global(ShownLocale(language.code));
                cx.notify();
            });
            rig.rig.window.simulate_resize(size(px(width), px(700.0)));
            rig.rig.window.run_until_parked();
            rig.redraw();
            let row = rig.drawn(&best, "").expect("drawn");
            assert_eq!(row.size, size(px(width), px(logic::FILE_HEIGHT)), "{at}");
            if width < 100.0 {
                // The icon and the button leave no room for text.
                continue;
            }
            let text = rig.drawn(&best, "-text").expect("drawn");
            let number = rig.drawn(&best, "-note").expect("drawn");
            let folder = rig.drawn(&best, "-folder").expect("drawn");
            for part in [number, folder] {
                let is_beside = part.left() >= text.left() && part.right() <= text.right();
                let is_inside = part.top() >= text.top() && part.bottom() <= text.bottom();
                assert!(is_beside && is_inside, "{at}: {part:?} in {text:?}");
            }
            assert!(number.right() < folder.left(), "{at}");
            assert!(folder.size.width > px(20.0), "{at}: {folder:?}");
            widths.push(number.size.width);
        }
        assert!(widths[0] > px(20.0), "{}", language.code);
        let is_whole = widths.iter().all(|width| *width == widths[0]);
        assert!(is_whole, "{}: the path is cut first", language.code);
    }
}

const MASS_BACK: &str = "launcher-files-back";
const MASS_HEADING: &str = "launcher-heading-Mass";

/// The rows of a mass that is listed file by file.
fn rows_of_mass() -> Vec<Row> {
    let heading = Row::FileHeading(FileHeading::Mass);
    let files = (0..MASS).map(Row::File);
    std::iter::once(heading).chain(files).collect()
}

impl FileRig {
    /// As [`Self::list_mass`], on a later day and with the time of the mass chosen.
    #[track_caller]
    fn list_mass_in_time(&mut self) -> String {
        self.set_days(1257);
        self.list_mass("clone");
        self.narrow_to_mass()
    }

    /// Chooses the time of the mass and gives the name of the file its row shows.
    #[track_caller]
    fn narrow_to_mass(&mut self) -> String {
        let time = self.view(|view| {
            let mass = view.tiles.iter().find(|tile| tile.mass().is_some());
            let TileKind::File(file) = &mass.expect("listed").kind else {
                unreachable!()
            };
            view.answer.times.period(file.span)
        });
        // The best match stands under no heading of time that could be clicked.
        let view = self.rig.view.clone();
        self.rig.window.update(|window, cx| {
            view.update(cx, |view, cx| view.show_only(Some(time), window, cx));
        });
        self.wait("the time", |rig| rig.is_answered(Some(time)));
        self.rig.advance(OPEN_GUARD);
        self.mass().expect("under its time")
    }

    /// The name and the number of the mass that is listed file by file.
    fn chosen(&mut self) -> Option<(String, usize)> {
        self.view(|view| {
            let mass = view.answer.mass.as_ref()?;
            Some((mass.name.clone(), mass.count))
        })
    }

    #[track_caller]
    fn wait_spread(&mut self) {
        self.wait("the files of the mass", |rig| {
            rig.view(|view| {
                let (answer, results) = (&view.answer, &view.answer.results);
                results.generation == answer.newest
                    && matches!(&results.only, Some(Only::Mass(key))
                        if answer.mass.as_ref().is_some_and(|mass| mass.key == *key))
            })
        });
    }

    /// Clicks the row of the mass, that of the file `name`, and waits for its files.
    #[track_caller]
    fn spread(&mut self, name: &str) {
        self.click_file(name);
        self.wait_spread();
        self.rig.advance(OPEN_GUARD);
        assert_eq!(self.file_rows(), rows_of_mass());
    }

    /// Whether the use of `file`, one of the folder "clone", is recorded.
    fn is_used(&mut self, file: &str) -> bool {
        let path = self.dir.join("docs").join("clone").join(file);
        let key = file_key(&path).expect("valid Unicode");
        let model = self.rig.model.clone();
        let snapshot = |cx: &App| model.read(cx).launcher.snapshot();
        self.rig.window.read(snapshot).usage.get(&key).is_some()
    }

    fn forget_shown(&mut self) {
        for file in self.titles() {
            let path = self.dir.join("docs").join("clone").join(file);
            self.search.forget(&path);
        }
        self.wait("no file, and the look for one ended", |rig| {
            let is_looking = rig.view(|view| view.wants_look() || view.is_looking_again);
            rig.titles().is_empty() && !is_looking
        });
    }

    #[track_caller]
    fn assert_no_mass(&mut self, after: &str) {
        assert_eq!(self.chosen(), None, "{after}");
        let is_wanted = self.view(|view| matches!(view.answer.wanted(), Some(Only::Mass(_))));
        assert!(!is_wanted, "{after}");
        let heading = Row::FileHeading(FileHeading::Mass);
        assert!(!self.file_rows().contains(&heading), "{after}: no name");
    }
}

#[gpui::test]
fn a_click_and_enter_on_a_mass_list_its_files_under_its_name(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-spread", &FEW_APPS, true, false, cx);
    let best = rig.list_mass("clone");
    for by_key in [false, true] {
        let newest = rig.newest();
        rig.select(&best);
        match by_key {
            true => rig.rig.keys("enter"),
            false => rig.click_file(&best),
        }
        assert_eq!(rig.chosen(), Some(("clone".into(), MASS)));
        assert_eq!(rig.newest(), newest + 1, "asked once");
        rig.wait_spread();
        assert_eq!(rig.file_rows(), rows_of_mass());
        let titles = rig.titles();
        assert!(titles.iter().all(|title| title.ends_with(".png")));
        assert!(!titles.iter().any(|title| rig.is_used(title)));
        assert_eq!(rig.selected(), titles[0]);
        assert_eq!(rig.mass(), None, "each is drawn as itself");
        assert_eq!(rig.drawn(&titles[0], "-note"), None);
        assert!(rig.drawn(&titles[0], "-reveal").is_some());
        for part in ["-name", "-count"] {
            let id = format!("{MASS_HEADING}{part}").leak();
            assert!(rig.rig.window.debug_bounds(id).is_some(), "{part}");
        }
        assert!(rig.rig.field_focused());
        assert_eq!(rig.view(|view| view.query.clone()), "report");

        rig.click_drawn(MASS_BACK);
        assert_eq!((rig.chosen(), rig.newest()), (None, newest + 2));
        rig.wait("all times", |rig| {
            rig.is_answered(None) && rig.mass().is_some()
        });
        assert_eq!(rig.titles().len(), 1 + REPORTS.len());
        assert!(rig.rig.field_focused());
        rig.rig.advance(OPEN_GUARD);
    }
    assert!(rig.called(FileCall::Look).is_empty(), "no file opened");
    assert_eq!((rig.rig.panels_closed(), rig.failure()), (0, None));
}

#[gpui::test]
fn the_files_of_a_mass_are_held_for_a_moment(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-spread-hold", &FEW_APPS, true, false, cx);
    let best = rig.list_mass("clone");
    rig.click_file(&best);
    rig.try_first_row();
    let chosen = Some(("clone".into(), MASS));
    assert_eq!((rig.chosen(), rig.is_opening()), (chosen, false));
    rig.wait_spread();
    rig.rig.advance(OPEN_GUARD);
    assert!(rig.called(FileCall::Look).is_empty(), "no file opened");

    let first = rig.titles()[0].clone();
    rig.rig.keys("enter");
    rig.wait("Enter", |rig| !rig.called(FileCall::Open).is_empty());
    assert_eq!(rig.called(FileCall::Open), [in_clone(&first)]);
}

#[gpui::test]
fn enter_and_a_click_on_a_file_of_a_spread_mass_open_it(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-spread-open", &FEW_APPS, true, false, cx);
    let best = rig.list_mass("clone");
    rig.spread(&best);
    let second = rig.titles()[1].clone();
    rig.rig.keys("down enter");
    rig.wait("Enter", |rig| !rig.called(FileCall::Open).is_empty());
    let mut opened = vec![in_clone(&second)];
    assert_eq!(rig.called(FileCall::Open), opened);
    rig.assert_no_mass("the opening clears the text");
    rig.wait("the end", |rig| !rig.is_opening());

    // A file that was opened has a row of its own.
    rig.wait("the use", |rig| {
        // The thread of the file may hand the use over only now.
        rig.rig.work();
        rig.is_used(&second)
    });
    rig.rig.window.simulate_input("report");
    let row = |view: &LauncherSection| {
        let tile = view.tiles.iter().find(|tile| tile.mass().is_some())?;
        (tile.mass()?.count == MASS - 1).then(|| tile.title.clone())
    };
    rig.wait("the others", |rig| {
        rig.is_answered(None) && rig.view(row).is_some()
    });
    rig.rig.advance(OPEN_GUARD);
    let best = rig.view(row).unwrap();
    rig.click_file(&best);
    rig.wait_spread();
    rig.rig.advance(OPEN_GUARD);
    let third = rig.titles()[2].clone();
    rig.click_file(&third);
    rig.wait("the click", |rig| rig.called(FileCall::Open).len() == 2);
    opened.push(in_clone(&third));
    assert_eq!(rig.called(FileCall::Open), opened);
    assert_eq!(rig.failure(), None);
}

#[gpui::test]
fn the_button_of_a_mass_still_shows_its_file_in_the_folder(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-mass-reveal", &FEW_APPS, true, false, cx);
    let best = rig.list_mass("clone");
    rig.click_reveal(&best);
    rig.wait("the folder", |rig| !rig.called(FileCall::Reveal).is_empty());
    assert_eq!(rig.called(FileCall::Reveal), [in_clone(&best)]);
    rig.assert_no_mass("the button");
}

#[gpui::test]
fn the_way_back_from_a_mass_leads_to_the_time_it_was_chosen_in(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-spread-back", &FEW_APPS, true, false, cx);
    let mut best = rig.list_mass_in_time();
    let time = rig.only().unwrap();
    let query = |rig: &mut FileRig| rig.view(|view| view.query.clone());
    for by_key in [false, true] {
        rig.spread(&best);
        assert_eq!(rig.only(), Some(time));
        assert_eq!(rig.rig.window.debug_bounds(BACK), None);
        match by_key {
            true => rig.rig.keys("escape"),
            false => rig.click_drawn(MASS_BACK),
        }
        assert_eq!((rig.chosen(), rig.only()), (None, Some(time)));
        let heading = Row::FileHeading(FileHeading::Time(time));
        assert_eq!(rig.file_rows()[0], heading);
        assert!(rig.rig.window.debug_bounds(BACK).is_some());
        assert_eq!(query(&mut rig), "report");
        rig.wait("its time", |rig| rig.is_answered(Some(time)));
        rig.rig.advance(OPEN_GUARD);
        best = rig.mass().expect("listed again");
    }
    rig.rig.keys("escape");
    assert_eq!((rig.only(), query(&mut rig).as_str()), (None, "report"));
    rig.wait("all times", |rig| rig.is_answered(None));
    rig.rig.advance(OPEN_GUARD);

    let best = rig.mass().unwrap();
    rig.spread(&best);
    rig.rig.keys("escape");
    assert_eq!((rig.chosen(), rig.only()), (None, None));
    assert_eq!(query(&mut rig), "report");
    assert_eq!(rig.rig.panels_closed(), 0);
    rig.rig.keys("escape");
    assert_eq!(query(&mut rig), "");
}

#[gpui::test]
fn a_text_a_chip_an_opening_a_day_and_the_search_off_end_a_mass(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-spread-end", &FEW_APPS, true, false, cx);
    let docs = rig.dir.join("docs");
    let best = rig.list_mass_in_time();
    let again = |rig: &mut FileRig| {
        rig.wait("all times", |rig| {
            rig.is_answered(None) && rig.mass().is_some()
        });
        rig.settle();
        rig.rig.advance(OPEN_GUARD);
        let best = rig.narrow_to_mass();
        rig.spread(&best);
    };

    rig.spread(&best);
    rig.rig.window.simulate_input("s");
    rig.assert_no_mass("a text");
    rig.rig.keys("backspace");

    again(&mut rig);
    rig.rig.click_chip(Filter::All);
    rig.assert_no_mass("a chip");
    rig.rig.click_chip(Filter::Files);

    again(&mut rig);
    rig.rig.reopen();
    rig.assert_no_mass("an opening");
    rig.rig.click_chip(Filter::Files);

    again(&mut rig);
    let newest = rig.newest();
    rig.set_days(1258);
    let view = rig.rig.view.clone();
    view.update(&mut rig.rig.window, |view, cx| view.follow_file_state(cx));
    rig.assert_no_mass("a day, before the answer");
    rig.redraw();
    rig.assert_no_mass("a day");
    assert_eq!((rig.newest(), rig.only()), (newest + 1, None), "asked once");

    again(&mut rig);
    rig.set(false, &[&docs]);
    rig.assert_no_mass("the search off");
    assert_eq!(rig.only(), None);
    rig.wait("the line", |rig| {
        rig.rig.line() == Some(StateLine::FilesOff)
    });
}

#[gpui::test]
fn a_mass_whose_last_file_went_keeps_its_way_back(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-spread-gone", &FEW_APPS, true, false, cx);
    let best = rig.list_mass_in_time();
    let time = rig.only().unwrap();
    rig.spread(&best);
    rig.forget_shown();
    let of_mass = Row::FileHeading(FileHeading::Mass);
    let line = Row::State(StateLine::NoMatch(Filter::Files));
    let searched = Row::Searched { lines: 1 };
    let rows = [of_mass, line.clone(), searched.clone()];
    rig.wait("the line", |rig| rig.file_rows() == rows);
    rig.click_drawn(MASS_BACK);
    assert_eq!((rig.chosen(), rig.only()), (None, Some(time)));
    rig.wait("its time", |rig| rig.is_answered(Some(time)));
    let of_time = Row::FileHeading(FileHeading::Time(time));
    let rows = [of_time, line, searched];
    rig.wait("the line of the time", |rig| rig.file_rows() == rows);
}

#[gpui::test]
fn a_new_day_ends_a_mass_of_all_times_without_files(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-spread-day", &FEW_APPS, true, false, cx);
    let best = rig.list_mass("clone");
    rig.spread(&best);
    rig.forget_shown();
    let of_mass = Row::FileHeading(FileHeading::Mass);
    let line = Row::State(StateLine::NoMatch(Filter::Files));
    let rows = [of_mass, line, Row::Searched { lines: 1 }];
    rig.wait("the line", |rig| rig.file_rows() == rows);
    rig.set_days(1257);
    rig.redraw();
    rig.assert_no_mass("a day");
    rig.wait_titles(&REPORTS);
}

#[gpui::test]
fn the_way_back_from_a_mass_takes_the_keyboard_and_loses_no_key(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-spread-focus", &FEW_APPS, true, false, cx);
    let best = rig.list_mass("clone");
    let to_back = &rig.tabs_to_heading();
    for key in ["enter", "space"] {
        rig.spread(&best);
        rig.rig.keys(to_back);
        assert!(!rig.rig.field_focused());
        rig.rig.keys(key);
        assert_eq!(rig.chosen(), None, "{key}");
        assert!(rig.rig.field_focused());
        rig.wait("all times", |rig| {
            rig.is_answered(None) && rig.mass().is_some()
        });
        rig.rig.advance(OPEN_GUARD);
    }

    rig.spread(&best);
    rig.rig.keys(to_back);
    let downs = vec!["down"; MASS - 1].join(" ");
    rig.rig.keys(&downs);
    let last = rig.titles().pop().unwrap();
    assert_eq!(rig.selected(), last, "every key came");
    assert!(!rig.rig.field_focused());
    rig.set_days(1257);
    rig.redraw();
    rig.assert_no_mass("a day");
    assert!(rig.rig.field_focused());
    assert!(rig.called(FileCall::Look).is_empty(), "no file opened");
}

#[gpui::test]
fn a_spread_mass_keeps_its_heights_in_every_language(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-spread-height", &FEW_APPS, true, false, cx);
    let best = rig.list_mass("long folder ".repeat(12).trim());
    rig.spread(&best);
    let first = rig.titles()[0].clone();
    let part = |name: &str| -> &'static str { format!("{MASS_HEADING}{name}").leak() };
    let (name, count) = (part("-name"), part("-count"));
    for language in &i18n::LANGUAGES {
        for (layout, width) in [
            (Layout::Grid, 308.0),
            (Layout::List, 308.0),
            (Layout::Grid, 80.0),
        ] {
            let at = format!("{} in {layout:?} at {width}", language.code);
            let view = rig.rig.view.clone();
            view.update(&mut rig.rig.window, |view, cx| {
                view.layout = layout;
                cx.set_global(ShownLocale(language.code));
                cx.notify();
            });
            rig.rig.window.simulate_resize(size(px(width), px(700.0)));
            rig.rig.window.run_until_parked();
            rig.redraw();
            let row = rig.drawn(&first, "").expect("drawn");
            assert_eq!(row.size, size(px(width), px(logic::FILE_HEIGHT)), "{at}");
            let mut drawn = |id| rig.rig.window.debug_bounds(id).expect("drawn");
            let (whole, back) = (drawn(MASS_HEADING), drawn(MASS_BACK));
            let (name, count) = (drawn(name), drawn(count));
            let height = px(logic::HEADING_HEIGHT);
            assert_eq!(whole.size, size(px(width), height), "{at}");
            assert!(back.right() < name.left(), "{at}");
            assert!(name.right() < count.left(), "{at}");
            assert!(count.right() <= whole.right(), "{at}");
            for part in [back, name, count] {
                let is_inside = part.top() >= whole.top() && part.bottom() <= whole.bottom();
                assert!(is_inside, "{at}: {part:?}");
            }
        }
    }
}

#[test]
fn the_controls_of_a_mass_have_their_names_in_every_language() {
    use super::super::files::{back_label, show_them_label};
    for language in &i18n::LANGUAGES {
        let back = back_label(language.code);
        let row = show_them_label("clone, 240", language.code);
        for name in [&back, &row] {
            let is_text = !name.trim().is_empty() && !name.contains(['%', '_']);
            assert!(is_text, "{}: {name:?}", language.code);
        }
        let more = row.strip_prefix("clone, 240").expect("the name first");
        assert!(more.chars().count() > 3, "{}: {row:?}", language.code);
        if language.code != "en" {
            assert_ne!(back, back_label("en"));
            assert_ne!(row, show_them_label("clone, 240", "en"));
        }
    }
    let row = show_them_label("clone, 240 files", "en");
    assert_eq!(row, "clone, 240 files. Show them");
    assert_eq!(back_label("en"), "Back");
}

const CONTINUE: &str = "launcher-heading-Recent";
const HIDE: &str = "launcher-recent-hide";

impl FileRig {
    /// Lists `REPORTS` as the files to go on with, each for its reason and so many seconds ago, in
    /// place of what the search answers.
    #[track_caller]
    fn list_recent(&mut self, reasons: [(Reason, u64); 2]) {
        // An index that came later would ask the search again.
        self.settle_disk();
        self.settle();
        self.rig.click_chip(Filter::Files);
        self.rig.window.simulate_input("report");
        self.wait_titles(&REPORTS);
        self.rig
            .keys(["backspace"; "report".len()].join(" ").as_str());
        assert_eq!(self.rig.state().0, "");
        self.offer_recent(reasons);
    }

    /// The end of [`Self::list_recent`], once the search found `REPORTS` and the text is blank.
    #[track_caller]
    fn offer_recent(&mut self, reasons: [(Reason, u64); 2]) {
        let view = self.rig.view.clone();
        view.update(&mut self.rig.window, |view, cx| {
            let now = view.model.read(cx).launcher.unix_now();
            let rows = &view.answer.results.rows;
            let files = REPORTS.iter().zip(reasons).map(|(name, (reason, ago))| {
                let row = rows.iter().find(|row| row.name == *name);
                RecentFile {
                    row: Arc::new(row.expect("found").clone()),
                    reason,
                    moment: (now - ago) as i64,
                }
            });
            // No answer of the search takes their place.
            view.newest_recent += 1;
            view.answer.recent = Arc::new(RecentFiles {
                generation: view.newest_recent,
                files: files.collect(),
            });
            view.replace_tiles(view.fresh_tiles(cx), cx);
        });
        self.rig.advance(OPEN_GUARD);
        self.redraw();
        let heading = Row::FileHeading(FileHeading::Recent);
        assert_eq!(self.file_rows(), [heading, Row::File(0), Row::File(1)]);
    }
}

#[gpui::test]
fn the_files_to_go_on_with_stand_under_continue_and_enter_opens_the_first(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-recent", &FEW_APPS, true, false, cx);
    rig.list_recent([(Reason::Opened, 5 * 60), (Reason::Added, 3 * 86_400)]);
    assert_eq!(rig.titles(), REPORTS);
    assert_eq!(rig.selected(), REPORTS[0]);
    let heading = rig.rig.window.debug_bounds(CONTINUE).expect("drawn");
    let count = format!("{CONTINUE}-count").leak();
    assert_eq!(rig.rig.window.debug_bounds(count), None);
    for name in REPORTS {
        let row = rig.drawn(name, "").expect("drawn");
        assert!(row.top() >= heading.bottom());
        let text = rig.drawn(name, "-text").expect("drawn");
        let note = rig.drawn(name, "-note").expect("the reason");
        let folder = rig.drawn(name, "-folder").expect("drawn");
        assert!(note.size.width > px(20.0) && note.top() > text.top());
        assert!(note.right() < folder.left() && note.top() == folder.top());
        assert!(rig.drawn(name, "-reveal").is_some());
    }

    rig.rig.keys("enter");
    rig.wait("Enter", |rig| !rig.called(FileCall::Open).is_empty());
    assert_eq!(rig.called(FileCall::Open), [REPORTS[0]]);
    let key = file_key(&rig.dir.join("docs").join(REPORTS[0])).unwrap();
    rig.wait("the use", |rig| {
        // The thread of the file may hand the use over only now.
        rig.rig.work();
        let model = rig.rig.model.clone();
        let snapshot = |cx: &App| model.read(cx).launcher.snapshot();
        rig.rig.window.read(snapshot).usage.get(&key).is_some()
    });
    assert_eq!(rig.failure(), None);
}

#[gpui::test]
fn the_files_to_go_on_with_keep_their_heights_in_every_language(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-recent-height", &FEW_APPS, true, false, cx);
    // The longest texts: two digits, and the reason with the longest word in most languages.
    rig.list_recent([(Reason::Changed, 59 * 60), (Reason::Opened, 23 * 3600)]);
    let name = format!("{CONTINUE}-name").leak();
    for language in &i18n::LANGUAGES {
        let mut widths = Vec::new();
        for (layout, width) in [
            (Layout::Grid, 1600.0),
            (Layout::Grid, 308.0),
            (Layout::List, 308.0),
            (Layout::Grid, 80.0),
        ] {
            let at = format!("{} in {layout:?} at {width}", language.code);
            let view = rig.rig.view.clone();
            view.update(&mut rig.rig.window, |view, cx| {
                view.layout = layout;
                cx.set_global(ShownLocale(language.code));
                cx.notify();
            });
            rig.rig.window.simulate_resize(size(px(width), px(700.0)));
            rig.rig.window.run_until_parked();
            rig.redraw();
            let mut drawn = |id| rig.rig.window.debug_bounds(id).expect("drawn");
            let (heading, name) = (drawn(CONTINUE), drawn(name));
            let height = px(logic::HEADING_HEIGHT);
            assert_eq!(heading.size, size(px(width), height), "{at}");
            let hide = drawn(HIDE);
            assert!(name.right() < hide.left(), "{at}");
            assert!(hide.right() <= heading.right(), "{at}");
            assert!(hide.right() > heading.right() - px(2.0), "{at}: at the end");
            for part in [name, hide] {
                let is_inside = part.top() >= heading.top() && part.bottom() <= heading.bottom();
                assert!(is_inside, "{at}: {part:?}");
            }
            for (place, file) in REPORTS.into_iter().enumerate() {
                let row = rig.drawn(file, "").expect("drawn");
                assert_eq!(row.size, size(px(width), px(logic::FILE_HEIGHT)), "{at}");
                if width < 100.0 {
                    // The icon and the button leave no room for text.
                    continue;
                }
                let text = rig.drawn(file, "-text").expect("drawn");
                let note = rig.drawn(file, "-note").expect("the reason");
                let folder = rig.drawn(file, "-folder").expect("drawn");
                for part in [note, folder] {
                    let is_beside = part.left() >= text.left() && part.right() <= text.right();
                    let is_inside = part.top() >= text.top() && part.bottom() <= text.bottom();
                    assert!(is_beside && is_inside, "{at}: {part:?} in {text:?}");
                }
                assert!(note.right() < folder.left(), "{at}");
                assert!(folder.size.width > px(20.0), "{at}: {folder:?}");
                widths.push((place, note.size.width));
            }
        }
        for (place, width) in &widths {
            let widest = widths[*place].1;
            assert!(widest > px(20.0), "{}", language.code);
            assert_eq!(*width, widest, "{}: the path is cut first", language.code);
        }
    }
}

impl FileRig {
    /// Lists `REPORTS` as the search offers them the day after their date, with nothing held.
    #[track_caller]
    fn list_offered(&mut self) {
        self.set_days(1);
        self.rig.click_chip(Filter::Files);
        self.wait_offered();
        self.settle();
        self.rig.advance(OPEN_GUARD);
        self.redraw();
    }

    #[track_caller]
    fn wait_offered(&mut self) {
        self.wait("the files to go on with", |rig| {
            rig.is_offering() && rig.titles() == REPORTS
        });
    }

    fn is_offering(&mut self) -> bool {
        self.file_rows()
            .contains(&Row::FileHeading(FileHeading::Recent))
    }

    /// The number of the newest request for the files to go on with.
    fn asked_recent(&mut self) -> u64 {
        self.view(|view| view.newest_recent)
    }

    /// Turns the setting `launcher.recent` on or off, as from the Settings window.
    fn offer(&mut self, on: bool) {
        self.rig.window.update(|_, cx| {
            let settings = &mut cx.global_mut::<TestSettings>().0;
            settings.set_key(crate::ID, "recent", on);
        });
        self.apply();
    }

    fn is_offer_on(&mut self) -> bool {
        let read = |cx: &App| host::section::<crate::LauncherSettings>(cx, crate::ID).recent;
        self.rig.window.read(read)
    }

    #[track_caller]
    /// `line`: the state line that is left; `None` for the card.
    fn assert_withdrawn(&mut self, line: Option<StateLine>) {
        assert!(self.titles().is_empty());
        assert_eq!(self.file_rows().len(), 1, "no heading");
        assert_eq!(self.rig.line(), line);
        assert_eq!(has_card(&mut self.rig), line.is_none());
        assert!(self.view(|view| view.answer.recent.files.is_empty()));
    }

    fn first_reason(&mut self) -> Option<(Reason, u64)> {
        let model = self.rig.model.clone();
        let now = |cx: &App| model.read(cx).launcher.unix_now();
        let now = self.rig.window.read(now);
        self.view(|view| view.answer.reason_of(&view.tiles[0], now))
    }
}

#[gpui::test]
fn files_with_a_blank_text_asks_once_for_the_files_to_go_on_with_and_holds_them(
    cx: &mut TestAppContext,
) {
    let mut rig = FileRig::open("launcher-files-offer", &FEW_APPS, true, false, cx);
    rig.set_days(1);
    let asked = rig.asked_recent();
    rig.rig.click_chip(Filter::Files);
    rig.wait_offered();
    assert!(rig.holds(REPORTS[0]) && rig.holds(REPORTS[1]));
    rig.rig.keys("enter");
    assert!(!rig.is_opening(), "held");
    rig.settle();
    assert_eq!(rig.asked_recent(), asked + 1);
    assert_eq!(rig.first_reason(), Some((Reason::Changed, 86_400)));

    rig.rig.advance(OPEN_GUARD);
    rig.rig.keys("enter");
    rig.wait("Enter", |rig| !rig.called(FileCall::Open).is_empty());
    assert_eq!(rig.called(FileCall::Open), [REPORTS[0]]);
    rig.wait("the end of the opening", |rig| !rig.is_opening());
    rig.rig.click_chip(Filter::All);
    rig.rig.click_chip(Filter::Files);
    assert_eq!(rig.asked_recent(), asked + 2);
    rig.wait("the use", |rig| {
        rig.first_reason() == Some((Reason::Opened, 0))
    });
    assert_eq!(rig.titles(), REPORTS);
}

#[gpui::test]
fn a_text_takes_the_place_of_the_files_to_go_on_with_until_it_is_blank(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-offer-text", &FEW_APPS, true, false, cx);
    rig.list_offered();
    let asked = rig.asked_recent();
    rig.rig.window.simulate_input("report");
    assert!(!rig.is_offering());
    rig.wait_titles(&REPORTS);
    rig.settle();
    assert!(!rig.is_offering());
    assert_eq!(rig.asked_recent(), asked);
    rig.rig
        .keys(["backspace"; "report".len()].join(" ").as_str());
    assert_eq!(rig.asked_recent(), asked + 1);
    rig.wait_offered();
}

#[gpui::test]
fn no_file_to_go_on_with_is_asked_for_under_another_chip_or_with_the_setting_off(
    cx: &mut TestAppContext,
) {
    let mut rig = FileRig::open("launcher-files-offer-chips", &FEW_APPS, true, false, cx);
    rig.list_offered();
    let asked = rig.asked_recent();
    for filter in [Filter::All, Filter::Apps, Filter::Actions] {
        rig.rig.click_chip(filter);
        rig.settle();
        assert!(!rig.is_offering(), "{filter:?}");
        assert_eq!(rig.asked_recent(), asked, "{filter:?}");
    }
    rig.offer(false);
    rig.rig.click_chip(Filter::Files);
    rig.settle();
    rig.assert_withdrawn(Some(StateLine::TypeForFiles));
    assert_eq!(rig.asked_recent(), asked);
}

#[gpui::test]
fn the_setting_changed_elsewhere_withdraws_the_files_and_brings_them_back(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-offer-setting", &FEW_APPS, true, false, cx);
    rig.list_offered();
    let asked = rig.asked_recent();
    rig.offer(false);
    rig.assert_withdrawn(Some(StateLine::TypeForFiles));
    assert_eq!(rig.asked_recent(), asked);
    rig.offer(true);
    rig.wait_offered();
    rig.settle();
    assert_eq!(rig.asked_recent(), asked + 1, "asked once");
}

#[gpui::test]
fn without_the_search_or_a_folder_no_file_to_go_on_with_is_kept_or_asked_for(
    cx: &mut TestAppContext,
) {
    let mut rig = FileRig::open("launcher-files-offer-off", &FEW_APPS, true, false, cx);
    let docs = rig.dir.join("docs");
    for (on, folders, line) in [
        (false, &[docs.as_path()][..], Some(StateLine::FilesOff)),
        (true, &[], None),
    ] {
        rig.list_offered();
        let asked = rig.asked_recent();
        rig.set(on, folders);
        rig.assert_withdrawn(line);
        rig.rig.click_chip(Filter::All);
        rig.rig.click_chip(Filter::Files);
        rig.settle();
        assert_eq!(rig.asked_recent(), asked, "{line:?}");
        rig.set(true, &[&docs]);
        rig.wait_offered();
    }
}

#[gpui::test]
fn the_files_to_go_on_with_are_asked_for_again_when_a_reading_ended(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-offer-reading", &FEW_APPS, true, false, cx);
    rig.list_offered();
    let asked = rig.asked_recent();
    let file = std::fs::File::create(rig.dir.join("docs/Newer.txt")).unwrap();
    let date = std::time::UNIX_EPOCH + Duration::from_secs(4_000_000_060);
    file.set_modified(date).unwrap();
    rig.refresh_folders();
    rig.wait_titles(&["Newer.txt", REPORTS[0], REPORTS[1]]);
    assert!(rig.holds("Newer.txt"), "it came by itself");
    assert_eq!(rig.selected(), "Newer.txt", "the first stays selected");
    rig.settle();
    assert_eq!(rig.asked_recent(), asked + 1);
}

impl FileRig {
    /// Makes `name` in the chosen folder, newer than `REPORTS` and not after the day of
    /// [`Self::list_offered`].
    fn make_offered(&self, name: &str) {
        let file = std::fs::File::create(self.dir.join("docs").join(name)).unwrap();
        let date = std::time::UNIX_EPOCH + Duration::from_secs(4_000_000_060);
        file.set_modified(date).unwrap();
    }

    /// Reads the folders as an opening does, and waits until the section has drawn after it.
    #[track_caller]
    fn read_quietly(&mut self) {
        let index = |rig: &mut Self| {
            rig.rig
                .window
                .read(|cx| rig.rig.model.read(cx).index.clone())
        };
        let readings = |rig: &mut Self| rig.rig.window.read(|cx| rig.rig.model.read(cx).readings);
        self.settle_disk();
        self.settle();
        let before = (index(self), readings(self));
        let told = Rc::new(Cell::new(false));
        let (model, tells) = (self.rig.model.clone(), told.clone());
        let watch = self
            .rig
            .window
            .update(|_, cx| cx.observe(&model, move |_, _| tells.set(true)));
        self.age_folders();
        self.files.refresh();
        self.wait("the new index", |rig| !Weak::ptr_eq(&index(rig), &before.0));
        self.settle();
        drop(watch);
        assert!(
            told.get(),
            "the section is woken, whatever the number of files"
        );
        assert_eq!(readings(self), before.1, "nobody waited for it");
    }
}

#[gpui::test]
fn the_files_to_go_on_with_follow_a_reading_that_shows_nothing(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-offer-quiet", &FEW_APPS, true, false, cx);
    rig.list_offered();
    let asked = rig.asked_recent();
    rig.make_offered("Newer.txt");
    rig.age_folders();
    rig.files.refresh();
    rig.wait_titles(&["Newer.txt", REPORTS[0], REPORTS[1]]);
    assert!(rig.holds("Newer.txt"), "it came by itself");
    rig.rig.keys("enter");
    assert!(!rig.is_opening(), "held");
    rig.settle();
    rig.redraw();
    assert_eq!(rig.asked_recent(), asked + 1, "asked once");

    // The folder has as many files as before.
    std::fs::remove_file(rig.dir.join("docs/Newer.txt")).unwrap();
    rig.make_offered("Other.txt");
    rig.read_quietly();
    rig.wait_titles(&["Other.txt", REPORTS[0], REPORTS[1]]);
    rig.settle();
    rig.redraw();
    assert_eq!(rig.asked_recent(), asked + 2, "asked once");
}

#[gpui::test]
fn a_new_index_asks_only_for_what_is_listed(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-offer-none", &FEW_APPS, true, false, cx);
    rig.list_offered();
    let asked = |rig: &mut FileRig| (rig.newest(), rig.asked_recent());
    for filter in [Filter::All, Filter::Apps, Filter::Actions] {
        rig.rig.click_chip(filter);
        let before = asked(&mut rig);
        rig.read_quietly();
        assert_eq!(asked(&mut rig), before, "{filter:?}");
    }
    rig.rig.click_chip(Filter::Files);
    rig.wait_offered();
    rig.rig.window.simulate_input("report");
    rig.wait_titles(&REPORTS);
    let before = asked(&mut rig);
    rig.read_quietly();
    assert_eq!(asked(&mut rig), (before.0 + 1, before.1), "a text");
    rig.rig
        .keys(["backspace"; "report".len()].join(" ").as_str());
    rig.wait_offered();
    rig.offer(false);
    let before = asked(&mut rig);
    rig.read_quietly();
    assert_eq!(asked(&mut rig), before, "the setting is off");
}

#[gpui::test]
fn the_files_of_a_folder_that_was_removed_are_not_offered(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-offer-removed", &FEW_APPS, true, false, cx);
    let (docs, more) = (rig.dir.join("docs"), rig.dir.join("more"));
    std::fs::create_dir_all(&more).unwrap();
    rig.make_offered("Newer.txt");
    std::fs::rename(docs.join("Newer.txt"), more.join("Newer.txt")).unwrap();
    rig.list_offered();
    rig.set(true, &[&docs, &more]);
    rig.wait_titles(&["Newer.txt", REPORTS[0], REPORTS[1]]);
    rig.settle_disk();
    rig.settle();
    rig.set(true, &[&docs]);
    rig.wait_offered();
}

#[gpui::test]
fn a_new_day_asks_for_no_file_to_go_on_with(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-offer-day", &FEW_APPS, true, false, cx);
    rig.list_offered();
    let asked = (rig.newest(), rig.asked_recent());
    rig.set_days(2);
    rig.redraw();
    rig.redraw();
    assert_eq!((rig.newest(), rig.asked_recent()), asked);
    assert!(rig.is_offering());
}

#[gpui::test]
fn only_the_newest_answer_changes_the_files_to_go_on_with(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-offer-late", &FEW_APPS, true, false, cx);
    rig.list_offered();
    let view = rig.rig.view.clone();
    view.update(&mut rig.rig.window, |view, _| view.newest_recent += 1);
    // The answer has another file less, but it is now that to an older request.
    rig.search.forget(&rig.dir.join("docs").join(REPORTS[0]));
    rig.settle();
    assert_eq!(rig.titles(), REPORTS);
    view.update(&mut rig.rig.window, |view, _| view.newest_recent -= 1);
    let model = rig.rig.model.clone();
    model.update(&mut rig.rig.window, |_, cx| cx.notify());
    rig.wait_titles(&REPORTS[1..]);
}

#[gpui::test]
fn the_answer_to_another_section_changes_the_files_to_go_on_with_too(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-offer-other", &FEW_APPS, true, false, cx);
    rig.list_offered();
    let of_other = rig.search.ask_recent();
    assert_eq!(of_other, rig.asked_recent() + 1);
    let search = rig.search.clone();
    wait_for("its answer", || search.recent().generation == of_other);
    rig.search.forget(&rig.dir.join("docs").join(REPORTS[0]));
    rig.wait_titles(&REPORTS[1..]);
    assert_eq!(rig.asked_recent(), of_other);
}

#[gpui::test]
fn the_control_of_continue_turns_the_setting_off_and_the_files_go_at_once(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-offer-hide", &FEW_APPS, true, false, cx);
    // It draws no window again.
    let host = folders::tests::storing_host();
    rig.rig.window.update(|_, cx| cx.set_global(host));
    // The four chips and the refresh button come first.
    let to_control = "tab tab tab tab tab tab";
    for key in [None, Some("enter"), Some("space")] {
        rig.offer(true);
        rig.list_offered();
        assert!(rig.is_offer_on());
        match key {
            None => rig.click_drawn(HIDE),
            Some(key) => {
                rig.rig.keys(to_control);
                assert!(!rig.rig.field_focused());
                rig.rig.keys(key);
            }
        }
        assert!(!rig.is_offer_on(), "{key:?}");
        rig.assert_withdrawn(Some(StateLine::TypeForFiles));
        assert!(rig.rig.field_focused(), "{key:?}");
    }
    assert!(rig.called(FileCall::Look).is_empty(), "no file opened");

    rig.offer(true);
    rig.list_offered();
    rig.rig.keys(to_control);
    rig.rig.keys("down");
    assert_eq!(rig.selected(), REPORTS[1], "every key came");
    assert!(!rig.rig.field_focused());
    rig.offer(false);
    assert!(rig.rig.field_focused());
    rig.rig.window.simulate_input("r");
    assert_eq!(rig.rig.state().0, "r");
}

#[test]
fn the_control_of_continue_has_its_name_in_every_language() {
    use super::super::files::hide_recent_label;
    let english = hide_recent_label("en");
    assert_eq!(english, "Do not offer files to continue with");
    for language in &i18n::LANGUAGES {
        let name = hide_recent_label(language.code);
        let is_text = !name.trim().is_empty() && !name.contains(['%', '_']);
        assert!(is_text, "{}: {name:?}", language.code);
        if language.code != "en" {
            assert_ne!(name, english, "{}", language.code);
        }
    }
}

impl FileRig {
    /// The section with the reports listed, on a system that takes a drag.
    #[track_caller]
    fn open_to_drag(name: &str, cx: &mut TestAppContext) -> Self {
        let mut rig = Self::open(name, &FEW_APPS, true, false, cx);
        rig.set_drag_out(true);
        rig.list_reports();
        rig
    }

    fn set_drag_out(&mut self, can: bool) {
        let view = self.rig.view.clone();
        view.update(&mut self.rig.window, |view, cx| {
            view.can_drag_out = can;
            cx.notify();
        });
        self.rig.window.run_until_parked();
    }

    fn press(&mut self, at: Point<Pixels>) {
        let button = MouseButton::Left;
        (self.rig.window).simulate_mouse_down(at, button, Modifiers::default());
    }

    fn move_pressed(&mut self, to: Point<Pixels>) {
        let button = MouseButton::Left;
        (self.rig.window).simulate_mouse_move(to, button, Modifiers::default());
    }

    fn release(&mut self, at: Point<Pixels>) {
        let button = MouseButton::Left;
        (self.rig.window).simulate_mouse_up(at, button, Modifiers::default());
        self.rig.work();
    }

    fn is_dragging(&mut self) -> bool {
        self.rig.window.read(|cx| cx.has_active_drag())
    }

    /// Presses the row of the file `name` and moves inside it, far enough for a drag; where the
    /// pointer is then.
    #[track_caller]
    fn pull(&mut self, name: &str) -> Point<Pixels> {
        let at = self.drawn(name, "").expect("drawn").center();
        self.press(at);
        assert!(!self.is_dragging(), "a press alone");
        let to = point(at.x + px(10.0), at.y);
        self.move_pressed(to);
        to
    }

    /// That nothing ran, no tile is held and no panel closed.
    #[track_caller]
    fn assert_untouched(&mut self) {
        self.settle();
        self.rig.work();
        assert!(!self.is_dragging());
        assert_eq!(self.titles(), ALL, "nothing ran, so the text stays");
        assert!(!self.is_opening() && !self.holds(REPORTS[0]));
        assert!(self.called(FileCall::Look).is_empty());
        assert!(self.called(FileCall::Open).is_empty());
        assert!(self.called(FileCall::Reveal).is_empty());
        assert_eq!((self.rig.panels_closed(), self.failure()), (0, None));
    }

    /// Clicks the row of the file `name`, which opens it.
    #[track_caller]
    fn click_opens(&mut self, name: &str) {
        self.click_file(name);
        self.wait("the click", |rig| !rig.called(FileCall::Open).is_empty());
        assert_eq!(self.called(FileCall::Open), [name]);
    }
}

#[gpui::test]
fn a_drag_inside_the_window_does_nothing_and_a_click_opens_as_before(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_to_drag("launcher-files-drag", cx);
    let view = rig.rig.view.clone();
    view.update(&mut rig.rig.window, |view, _| {
        view.presentation = Presentation::Popover;
    });
    let to = rig.pull(REPORTS[0]);
    assert!(rig.is_dragging());
    rig.release(to);
    rig.assert_untouched();

    rig.pull(REPORTS[0]);
    let other = rig.drawn(REPORTS[1], "").expect("drawn").center();
    rig.move_pressed(other);
    assert!(rig.is_dragging());
    rig.release(other);
    rig.assert_untouched();
    rig.click_opens(REPORTS[0]);
}

#[gpui::test]
fn a_drag_that_leaves_the_window_does_nothing_there_or_back(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_to_drag("launcher-files-drag-out", cx);
    let outside = point(px(-40.0), px(-40.0));
    for comes_back in [true, false] {
        let on_row = rig.pull(REPORTS[0]);
        rig.move_pressed(outside);
        assert!(rig.is_dragging());
        let end = if comes_back { on_row } else { outside };
        rig.move_pressed(end);
        assert!(rig.is_dragging());
        rig.release(end);
        rig.assert_untouched();
    }
    rig.click_opens(REPORTS[0]);
}

impl FileRig {
    fn dragged(&mut self) -> Option<String> {
        let name = (self.rig.window).read(|cx| self.rig.view.read(cx).dragged_name(cx));
        name.map(String::from)
    }

    fn show(&mut self, shown: bool) {
        self.rig
            .surface
            .update(&mut self.rig.window, |surface, cx| {
                surface.shown = shown;
                cx.notify();
            });
        self.rig.window.run_until_parked();
    }

    /// Another section on the same model, in a window of its own beside the first one.
    pub(super) fn open_window_too(&mut self) -> (Entity<Surface>, VisualTestContext) {
        self.open_window_as(Presentation::Window)
    }

    /// [`Self::open_window_too`] with the section shown as `presentation`.
    pub(super) fn open_window_as(
        &mut self,
        presentation: Presentation,
    ) -> (Entity<Surface>, VisualTestContext) {
        let model = self.rig.model.clone();
        let mut shown_in = None;
        let handle = (self.rig.window).open_window(size(px(308.0), px(400.0)), |window, cx| {
            let close: CloseSection = Rc::new(|_, _| {});
            let section = cx.new(|cx| LauncherSection::new(model, close, presentation, window, cx));
            let surface = cx.new(|cx| Surface {
                focus: cx.focus_handle(),
                section,
                shown: true,
                clicks: 0,
                has_other_drag: false,
                place: 0,
            });
            shown_in = Some(surface.clone());
            Root::new(surface, window, cx)
        });
        let window = VisualTestContext::from_window(handle.into(), &self.rig.window);
        (shown_in.unwrap(), window)
    }

    /// Closes the window and shows a new section of the same model in another one, as the launcher
    /// window does. No window is open between. Gives the old section: released later, that would
    /// find the new window.
    #[must_use]
    pub(super) fn open_another_window(&mut self) -> Entity<LauncherSection> {
        self.open_another_as(Presentation::Window)
    }

    /// [`Self::open_another_window`] with the new section shown as `presentation`.
    #[must_use]
    pub(super) fn open_another_as(
        &mut self,
        presentation: Presentation,
    ) -> Entity<LauncherSection> {
        self.rig.window.update(|window, _| window.remove_window());
        self.rig.window.run_until_parked();
        assert!(self.rig.window.read(|cx| cx.windows().is_empty()));

        let (surface, window) = self.open_window_as(presentation);
        self.rig.surface = surface;
        let view = (self.rig.window).read(|cx| self.rig.surface.read(cx).section.clone());
        let old = std::mem::replace(&mut self.rig.view, view);
        self.rig.window = window;
        let view = self.rig.view.clone();
        self.rig.window.update(|window, cx| {
            window.activate_window();
            view.update(cx, |view, cx| view.focus_field(window, cx));
        });
        self.rig.window.run_until_parked();
        old
    }

    /// Presses what `Surface::has_other_drag` shows and moves on it.
    #[track_caller]
    fn pull_other(&mut self) -> Point<Pixels> {
        self.rig
            .surface
            .update(&mut self.rig.window, |surface, cx| {
                surface.has_other_drag = true;
                cx.notify();
            });
        self.rig.window.run_until_parked();
        let at = self.rig.window.debug_bounds("other-drag").expect("drawn");
        self.press(at.center());
        let to = at.center() + point(px(10.0), px(0.0));
        self.move_pressed(to);
        assert!(self.is_dragging());
        to
    }
}

#[gpui::test]
fn escape_ends_a_drag_and_only_the_next_one_closes(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-drag-escape", &FEW_APPS, true, false, cx);
    rig.set_drag_out(true);
    rig.list_recent([(Reason::Opened, 60), (Reason::Opened, 120)]);
    let rows = rig.file_rows();
    let to = rig.pull(REPORTS[1]);
    assert!(rig.is_dragging());
    rig.rig.keys("escape");
    assert!(!rig.is_dragging());
    assert_eq!(rig.rig.closed.get(), 0);
    assert_eq!(rig.file_rows(), rows);
    rig.release(to);
    assert!(rig.called(FileCall::Look).is_empty(), "no click");

    let to = rig.pull(REPORTS[1]);
    rig.release(to);
    rig.rig.keys("escape");
    assert_eq!(rig.rig.closed.get(), 1, "that drag was over");
}

#[gpui::test]
fn escape_during_a_drag_leaves_the_text(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_to_drag("launcher-files-drag-escape-text", cx);
    let to = rig.pull(REPORTS[0]);
    assert!(rig.is_dragging());
    rig.rig.keys("escape");
    assert_eq!(rig.rig.state().0, "report");
    rig.release(to);
    rig.assert_untouched();
    rig.rig.keys("escape");
    assert_eq!((rig.rig.state().0.as_str(), rig.rig.closed.get()), ("", 0));
}

#[gpui::test]
fn a_drag_ends_with_its_section_and_the_next_one_is_of_its_own_file(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_to_drag("launcher-files-drag-gone", cx);
    rig.pull(REPORTS[0]);
    assert_eq!(rig.dragged().as_deref(), Some(REPORTS[0]));
    rig.show(false);
    assert!(!rig.is_dragging(), "no longer drawn");
    rig.show(true);
    let to = rig.pull(REPORTS[1]);
    assert_eq!(rig.dragged().as_deref(), Some(REPORTS[1]));
    rig.release(to);

    let surface = rig.rig.surface.clone();
    rig.pull(REPORTS[0]);
    surface.update(&mut rig.rig.window, |surface, cx| {
        surface.place += 1;
        cx.notify();
    });
    rig.rig.window.run_until_parked();
    assert!(!rig.is_dragging(), "opened elsewhere");

    rig.pull(REPORTS[0]);
    assert!(rig.is_dragging());
    let model = rig.rig.model.clone();
    let other = rig.rig.window.update(|window, cx| {
        let close: CloseSection = Rc::new(|_, _| {});
        cx.new(|cx| LauncherSection::new(model, close, Presentation::Window, window, cx))
    });
    rig.rig.view = other.clone();
    surface.update(&mut rig.rig.window, |surface, _| surface.section = other);
    assert!(!rig.is_dragging(), "released");
}

#[gpui::test]
fn a_drag_left_by_the_last_window_ends_when_the_launcher_opens(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_to_drag("launcher-files-drag-window", cx);
    rig.pull(REPORTS[0]);
    assert!(rig.is_dragging());
    let _old = rig.open_another_window();
    assert!(!rig.is_dragging());

    rig.set_drag_out(true);
    rig.list_reports();
    let to = rig.pull(REPORTS[1]);
    assert_eq!(rig.dragged().as_deref(), Some(REPORTS[1]));
    rig.release(to);
}

#[gpui::test]
fn the_drag_of_another_view_goes_on_when_the_section_goes_and_opens(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_to_drag("launcher-files-drag-other", cx);
    let to = rig.pull(REPORTS[0]);
    rig.release(to);
    let to = rig.pull_other();
    rig.show(false);
    assert!(rig.is_dragging(), "no longer drawn");
    rig.show(true);
    assert!(rig.is_dragging(), "opened");
    rig.release(to);
    assert!(!rig.is_dragging());
}

#[gpui::test]
fn the_selected_file_is_not_dragged_once_it_is_found_in_the_cloud(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_with_pictures("launcher-files-drag-found-cloud", cx);
    rig.set_drag_out(true);
    (rig.rig.system).set(|world| world.file_in_cloud = Some(Ok(true)));
    rig.list_two_times();
    rig.select(REPORTS[0]);
    rig.pass(logic::PICTURE_REST);
    assert!(!rig.wait_answer());
    let to = rig.pull(REPORTS[1]);
    assert!(rig.is_dragging(), "nothing is known of this one");
    rig.release(to);

    rig.pull(REPORTS[0]);
    assert!(!rig.is_dragging());
    rig.release(point(px(-40.0), px(-40.0)));
}

#[gpui::test]
fn a_file_that_is_held_is_not_dragged(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-drag-held", &FEW_APPS, true, false, cx);
    rig.set_drag_out(true);
    rig.type_held_back("report");
    rig.let_through();
    assert!(rig.holds(REPORTS[0]), "it just came");
    let to = rig.pull(REPORTS[0]);
    assert!(!rig.is_dragging());
    rig.release(to);
    rig.rig.advance(OPEN_GUARD);
    rig.assert_untouched();

    let to = rig.pull(REPORTS[0]);
    assert!(rig.is_dragging(), "held no longer");
    rig.release(to);
}

#[gpui::test]
fn a_mass_of_files_is_not_dragged_and_a_click_still_lists_them(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-drag-mass", &FEW_APPS, true, false, cx);
    rig.set_drag_out(true);
    let best = rig.list_mass("clone");
    rig.pull(&best);
    assert!(!rig.is_dragging());
    rig.release(point(px(-40.0), px(-40.0)));
    assert_eq!(rig.chosen(), None);
    rig.spread(&best);

    let to = rig.pull(&best);
    assert!(rig.is_dragging(), "drawn as itself now");
    rig.release(to);
}

#[gpui::test]
fn a_file_in_the_cloud_is_not_dragged(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_to_drag("launcher-files-drag-cloud", cx);
    rig.mark_in_cloud(REPORTS[0]);
    let to = rig.pull(REPORTS[0]);
    assert!(!rig.is_dragging());
    rig.release(to);
    rig.wait("a click", |rig| !rig.called(FileCall::Open).is_empty());
}

#[gpui::test]
fn no_file_is_dragged_where_the_system_takes_no_drag(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_to_drag("launcher-files-drag-absent", cx);
    rig.set_drag_out(false);
    let to = rig.pull(REPORTS[0]);
    assert!(!rig.is_dragging());
    rig.release(to);
    rig.wait("a click", |rig| !rig.called(FileCall::Open).is_empty());
}

#[gpui::test]
fn a_press_on_the_button_that_moves_drags_nothing(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_to_drag("launcher-files-drag-button", cx);
    let at = rig.drawn(REPORTS[0], "-reveal").expect("drawn").center();
    rig.press(at);
    let to = point(at.x + px(5.0), at.y);
    rig.move_pressed(to);
    assert!(!rig.is_dragging());
    assert!(rig.rig.field_focused());
    rig.release(to);
    rig.wait("the button", |rig| !rig.called(FileCall::Reveal).is_empty());
    assert_eq!(rig.called(FileCall::Reveal), [REPORTS[0]]);
    assert!(rig.called(FileCall::Open).is_empty());
}

#[gpui::test]
fn a_picture_that_came_wakes_the_observers_of_the_model(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (system, shown) = (FakeSystem::new(&FEW_APPS), Presentation::Window);
    let mut rig = Rig::open("launcher-picture", system, shown, cx);
    rig.work();
    let (model, woken) = (rig.model.clone(), Rc::new(Cell::new(0)));
    let count = woken.clone();
    let _observer = rig
        .window
        .update(|_, cx| cx.observe(&model, move |_, _| count.set(count.get() + 1)));
    let path = Path::new("/a/one.png");
    let ask = |rig: &mut Rig| {
        let model = rig.model.clone();
        rig.window
            .read(|cx| model.read(cx).ask_picture(path, 320.0, 200.0, 2.0))
    };
    let asked = ask(&mut rig);
    wait_for("the observers wake", || {
        rig.window.run_until_parked();
        woken.get() > 0
    });
    let picture = rig.window.read(|cx| model.read(cx).picture()).unwrap();
    assert_eq!((picture.generation, &*picture.path), (asked, path));
    assert!(picture.image.is_ok());
    assert_eq!(woken.get(), 1);

    rig.window.read(|cx| model.read(cx).forget_picture());
    assert!(rig.window.read(|cx| model.read(cx).picture()).is_none());
    assert!(ask(&mut rig) > asked);
}

const PANE: &str = "launcher-pane";
const PANE_ICON: &str = "launcher-pane-icon";
const PANE_IMAGE: &str = "launcher-pane-image";
const PANE_NAME: &str = "launcher-pane-name";

/// The number of the local day of `time`, in seconds since 1970.
fn day_of(time: u64) -> i64 {
    local_day(time * 1000, utc_offset(time as i64))
}

/// The local date of `time`, in seconds since 1970.
fn date(time: u64) -> String {
    let (year, month, day) = civil_from_days(day_of(time));
    date_text(year, month, day)
}

impl FileRig {
    /// Where the pane, the box of its picture, its name and its note are drawn.
    #[track_caller]
    fn pane(&mut self) -> [Bounds<Pixels>; 4] {
        let parts = [
            PANE,
            "launcher-pane-picture",
            PANE_NAME,
            "launcher-pane-note",
        ];
        parts.map(|part| self.bounds(part).expect(part))
    }

    /// The name and the note the pane shows, and none while it is blank.
    #[track_caller]
    fn pane_text(&mut self) -> Option<(String, Option<String>)> {
        let view = self.rig.view.clone();
        let content = (self.rig.window).read(|cx| view.read(cx).pane_content(cx));
        let is_filled = self.bounds(PANE_ICON).is_some() != self.bounds(PANE_IMAGE).is_some();
        assert_eq!(is_filled, content.is_some());
        content.map(|(_, text)| (text.name, text.note))
    }
}

#[gpui::test]
fn the_pane_has_its_room_only_under_files_with_the_search_on(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_centre("launcher-pane-room", false, cx);
    let docs = rig.dir.join("docs");
    assert_eq!(rig.bounds(PANE), None, "at the opening");
    rig.rig.click_chip(Filter::Files);
    let blank = rig.pane();
    rig.rig.window.simulate_input("report");
    rig.wait_titles(&REPORTS);
    assert_ne!(rig.pane(), blank, "the strip stands over it");

    for filter in [Filter::All, Filter::Apps, Filter::Actions] {
        rig.rig.click_chip(filter);
        assert_eq!(rig.bounds(PANE), None, "{filter:?}");
    }
    rig.rig.click_chip(Filter::Files);
    rig.pane();
    rig.set(false, &[&docs]);
    assert_eq!(rig.bounds(PANE), None, "the search off");
    rig.set(true, &[]);
    assert_eq!(rig.bounds(PANE), None, "no folder");
    rig.set(true, &[&docs]);
    rig.pane();
}

#[gpui::test]
fn the_pane_has_its_room_while_the_folders_are_read_for_the_first_time(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_centre("launcher-pane-reading", true, cx);
    rig.rig.click_chip(Filter::Files);
    rig.rig.window.simulate_input("report");
    let reading = Some(StateLine::ReadingFolders);
    rig.wait("the reading", |rig| rig.rig.line() == reading);
    let before = rig.pane();
    assert_eq!(rig.pane_text(), None);
    rig.disk.set(|world| world.stuck_walks.clear());
    rig.wait_titles(&REPORTS);
    assert_eq!(rig.pane(), before);
    assert_eq!(rig.pane_text().expect("a file").0, REPORTS[0]);
}

#[gpui::test]
fn the_main_window_has_no_pane(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-pane-window", &FEW_APPS, true, false, cx);
    rig.rig.window.simulate_resize(CENTRE);
    rig.list_two_times();
    assert_eq!(rig.bounds(PANE), None);
    let row = rig.drawn(NEW, "").expect("drawn");
    assert_eq!(row.size.width, CENTRE.width);
}

#[gpui::test]
fn the_pane_stands_right_of_the_list_under_the_strip(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_centre("launcher-pane-place", false, cx);
    rig.rig.click_chip(Filter::Files);
    let chips = rig.rig.chip(Filter::Files);
    assert_eq!(rig.pane()[0].top(), chips.bottom() + px(tokens::GAP));

    rig.list_two_times();
    let strip = rig.strip();
    assert_eq!((strip.left(), strip.right()), (px(0.0), CENTRE.width));
    let [pane, picture, name, note] = rig.pane();
    assert_eq!(pane.size.width, px(logic::PANE_WIDTH));
    assert_eq!(pane.right(), CENTRE.width);
    assert_eq!(pane.top(), strip.bottom() + px(tokens::GAP));
    assert_eq!(pane.bottom(), CENTRE.height);
    let row = rig.drawn(NEW, "").expect("drawn");
    assert_eq!(row.left(), px(0.0));
    assert_eq!(row.right(), pane.left() - px(logic::PANE_GAP));
    assert_eq!(row.top(), pane.top() + px(logic::HEADING_HEIGHT));

    assert_eq!((picture.top(), note.bottom()), (pane.top(), pane.bottom()));
    assert_eq!(picture.size.width, pane.size.width);
    assert!(picture.bottom() < name.top() && name.bottom() < note.top());
    let icon = rig.bounds(PANE_ICON).expect("drawn");
    assert_eq!(icon.center(), picture.center());

    assert_eq!(rig.view(|view| view.width.get()), f32::from(CENTRE.width));
    let (height, plain, chip_rows) = rig.view(|view| {
        let (rows, layout) = (view.rows.keys(), view.layout);
        let plain = logic::section_height(
            rows,
            layout,
            view.chip_rows,
            false,
            true,
            PhraseSize::default(),
        );
        (view.height(), plain, view.chip_rows)
    });
    assert_eq!((height, chip_rows), (plain, 1));
}

/// The list must end where the pane does: a row that is cut there is reached by scrolling.
#[gpui::test]
fn the_list_beside_the_pane_is_as_high_as_it(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_centre("launcher-pane-scroll", false, cx);
    for minute in 0..15 {
        rig.make_newer(&format!("Report {minute}.txt"), minute);
    }
    rig.refresh_folders();
    rig.settle_disk();
    rig.rig.click_chip(Filter::Files);
    rig.rig.window.simulate_input("report");
    rig.wait("the files", |rig| {
        rig.is_answered(None) && rig.titles().len() == 15 + REPORTS.len()
    });
    let last = rig.titles().pop().unwrap();
    for _ in 1..rig.titles().len() {
        rig.rig.keys("down");
    }
    assert_eq!(rig.selected(), last);
    let row = rig.drawn(&last, "").expect("drawn");
    let bottom = rig.pane()[0].bottom();
    assert_eq!((row.bottom(), bottom), (CENTRE.height, CENTRE.height));
    assert_eq!(rig.pane_text().expect("a file").0, last);
}

#[gpui::test]
fn no_answer_moves_the_pane_or_the_list_beside_it(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_centre("launcher-pane-shift", false, cx);
    rig.rig.click_chip(Filter::Files);
    rig.type_held_back("report");
    let room = rig.pane();
    rig.let_through();
    assert_eq!(rig.titles(), REPORTS);
    assert_eq!(rig.pane(), room, "the first answer");

    rig.rig.keys("escape");
    rig.list_two_times();
    let first = rig.drawn(NEW, "").expect("drawn");
    assert_eq!(rig.pane(), room);
    rig.type_held_back("report ");
    assert_eq!(rig.drawn(NEW, ""), Some(first), "before the answer");
    assert_eq!(rig.pane(), room, "before the answer");
    rig.let_through();
    assert_eq!(rig.drawn(NEW, ""), Some(first), "after the answer");
    assert_eq!(rig.pane(), room, "after the answer");

    rig.type_held_back("reportless");
    assert_eq!(rig.pane(), room);
    rig.let_through();
    assert!(rig.titles().is_empty());
    assert_eq!(rig.pane(), room, "without a match");
    assert_eq!(rig.pane_text(), None);
}

#[gpui::test]
fn the_pane_tells_of_the_selected_file_and_no_text_moves_it(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_centre("launcher-pane-text", false, cx);
    let docs = rig.dir.join("docs");
    let long = format!("Report {}.txt", "of a long name ".repeat(14));
    let folder = "Report folder";
    std::fs::create_dir(docs.join(folder)).unwrap();
    let modified = std::fs::metadata(docs.join(folder)).unwrap().modified();
    let made = modified.unwrap().duration_since(std::time::UNIX_EPOCH);
    std::fs::write(docs.join(NEW), [0; 2048]).unwrap();
    rig.make_newest(&long);
    let file = std::fs::File::options().write(true).open(docs.join(NEW));
    let newest = std::time::UNIX_EPOCH + Duration::from_secs(4_100_000_000);
    file.unwrap().set_modified(newest).unwrap();
    rig.refresh_folders();
    rig.settle_disk();
    rig.rig.click_chip(Filter::Files);
    rig.rig.window.simulate_input("report");
    rig.wait("the files", |rig| {
        rig.is_answered(None) && rig.titles().len() == 5
    });
    rig.settle();
    rig.mark_in_cloud(REPORTS[1]);

    let notes = [
        (NEW, format!("{} · 2 KB", date(4_100_000_000))),
        (&long, format!("{} · 0 B", date(4_100_000_000))),
        (REPORTS[0], format!("{} · 0 B", date(4_000_000_000))),
        (REPORTS[1], t!("launcher.section.in_cloud")),
        (folder, date(made.unwrap().as_secs())),
    ];
    let room = rig.pane();
    for (index, title) in rig.titles().into_iter().enumerate() {
        if index > 0 {
            rig.rig.keys("down");
        }
        let (_, note) = notes.iter().find(|(name, _)| *name == title).unwrap();
        assert_eq!(rig.pane_text(), Some((title.clone(), Some(note.clone()))));
        assert_eq!(rig.pane(), room, "{title}");
        let text = rig.bounds("launcher-pane-name-text").expect("drawn");
        let line = room[2].size.height / 2.0;
        let lines = if title == long { 2.0 } else { 1.0 };
        assert_eq!(text.size.height, line * lines, "{title}");
    }
}

#[gpui::test]
fn the_pane_tells_of_a_mass_of_files_what_its_row_does(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_centre("launcher-pane-mass", false, cx);
    let best = rig.list_mass("clone");
    rig.mark_in_cloud(&best);
    rig.select(&best);
    let number = format!("{MASS} files");
    assert_eq!(rig.pane_text(), Some(("clone".into(), Some(number))));
}

#[gpui::test]
fn the_pane_takes_neither_the_keyboard_nor_a_click(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_centre("launcher-pane-keys", false, cx);
    rig.list_two_times();
    for part in rig.pane() {
        rig.rig.window.update(|window, cx| window.blur(cx));
        assert!(!rig.rig.field_focused());
        rig.click_at(part.center());
        assert!(rig.rig.field_focused());
    }
    assert_eq!(rig.called(FileCall::Look), [""; 0]);
    assert_eq!(rig.selected(), NEW);
    assert_eq!(rig.rig.closed.get(), 0);

    let to_heading = rig.tabs_to_heading();
    rig.rig.keys(&format!("{to_heading}enter"));
    rig.wait("one time", |rig| rig.is_answered(Some(OF_2096)));

    // Nothing is listed, so past the chips and the refresh button only the pane could stop it.
    rig.type_held_back("reportless");
    rig.let_through();
    rig.pane();
    rig.rig.keys(&["tab"; Filter::ALL.len() + 1].join(" "));
    assert!(!rig.rig.field_focused());
    rig.rig.keys("tab");
    assert!(rig.rig.field_focused());
}

/// Longer than any rest.
const LONG: Duration = Duration::from_secs(10);

/// A picture the pane drew: as it came and decoded.
type Drawn = (Arc<Image>, Arc<gpui::RenderImage>);

impl FileRig {
    /// [`Self::open_centre`] with a real picture for each file.
    fn open_with_pictures(name: &str, cx: &mut TestAppContext) -> Self {
        let rig = Self::open_centre(name, false, cx);
        rig.rig.system.set(|world| world.gives_png = true);
        rig
    }

    fn pass(&mut self, time: Duration) {
        self.rig.advance(time);
        self.rig.window.run_until_parked();
    }

    /// The file and the number of the section's newest request for a picture.
    fn asked(&mut self) -> Option<(String, u64)> {
        let (path, number) = self.view(|view| view.asked_picture())?;
        Some((path.file_name().unwrap().to_str().unwrap().into(), number))
    }

    /// Waits until the newest request has its answer, and gives whether that is a picture.
    #[track_caller]
    fn wait_answer(&mut self) -> bool {
        let model = self.rig.model.clone();
        let (_, asked) = self.asked().expect("asked");
        let answer = move |rig: &mut Self| {
            let picture = rig.rig.window.read(|cx| model.read(cx).picture())?;
            (picture.generation == asked).then(|| picture.image.is_ok())
        };
        self.wait("the answer", |rig| answer(rig).is_some());
        answer(self).unwrap()
    }

    /// Waits until the pane shows the picture of the file `name`, which must be asked for by now.
    #[track_caller]
    fn wait_picture(&mut self, name: &str) -> Drawn {
        assert_eq!(self.asked().expect("asked").0, name);
        assert!(self.wait_answer());
        self.wait("the picture", |rig| rig.bounds(PANE_IMAGE).is_some());
        self.drawn_picture()
    }

    #[track_caller]
    fn drawn_picture(&mut self) -> Drawn {
        assert!(self.bounds(PANE_IMAGE).is_some() && self.bounds(PANE_ICON).is_none());
        let (image, decoded) = self.view(|view| view.held_picture()).expect("held");
        let drawn = (image, decoded.expect("decoded"));
        assert_eq!(self.kept(&drawn), (true, true));
        drawn
    }

    /// Whether gpui keeps `drawn` decoded, and in the atlas of the window.
    fn kept(&mut self, (image, decoded): &Drawn) -> (bool, bool) {
        self.rig.window.update(|window, cx| {
            (
                image.is_asset_cached(cx),
                window.has_image_atlas_entry(decoded),
            )
        })
    }

    /// Nothing is asked for, held or left in the model.
    #[track_caller]
    fn assert_no_picture(&mut self) {
        assert_eq!(self.asked(), None);
        assert!(self.view(|view| view.held_picture()).is_none());
        let model = self.rig.model.clone();
        let picture = self.rig.window.read(|cx| model.read(cx).picture());
        assert!(picture.is_none());
        assert!(self.bounds(PANE_IMAGE).is_none());
    }

    /// Lists `NEW` and `REPORTS` and waits for the picture of `NEW`, which is selected.
    #[track_caller]
    fn show_first_picture(&mut self) -> Drawn {
        self.list_two_times();
        assert_eq!(self.selected(), NEW);
        self.pass(logic::PICTURE_REST);
        self.wait_picture(NEW)
    }
}

#[gpui::test]
fn the_picture_is_asked_for_once_when_the_selection_rests(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_with_pictures("launcher-picture-rest", cx);
    let first = rig.show_first_picture();
    let (_, number) = rig.asked().unwrap();
    let calls = rig.called(FileCall::Picture).len();

    let gap = logic::PICTURE_REST / 4;
    rig.rig
        .system
        .set(|world| world.file_held = Some(FileCall::Picture));
    for key in ["down", "down", "up"] {
        rig.rig.keys(key);
        assert!(rig.bounds(PANE_IMAGE).is_none(), "that of another file");
        rig.pass(gap);
    }
    assert_eq!(
        rig.asked(),
        Some((NEW.into(), number)),
        "three presses inside one rest"
    );
    rig.pass(logic::PICTURE_REST - gap - Duration::from_millis(1));
    assert_eq!(
        rig.asked(),
        Some((NEW.into(), number)),
        "before the rest ended"
    );
    rig.pass(Duration::from_millis(1));
    assert_eq!(rig.asked(), Some((REPORTS[0].into(), number + 1)));
    rig.pass(LONG);
    assert_eq!(rig.asked(), Some((REPORTS[0].into(), number + 1)));
    assert!(rig.pane_text().is_some() && rig.bounds(PANE_IMAGE).is_none());
    assert_eq!(rig.kept(&first), (false, false), "the replaced one");

    rig.answer(|_| ());
    let second = rig.wait_picture(REPORTS[0]);
    assert_ne!(first.0.id(), second.0.id());
    assert_eq!(rig.called(FileCall::Picture)[calls..], [REPORTS[0]]);

    rig.rig.keys("down");
    assert!(rig.bounds(PANE_IMAGE).is_none());
    rig.rig.keys("up");
    assert!(Arc::ptr_eq(&rig.drawn_picture().0, &second.0), "at once");
    rig.pass(LONG);
    assert_eq!(rig.asked(), Some((REPORTS[0].into(), number + 1)));
}

#[gpui::test]
fn under_a_blank_text_a_picture_takes_an_arrow_key(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_with_pictures("launcher-picture-blank", cx);
    let reasons = [(Reason::Opened, 60), (Reason::Opened, 120)];
    rig.list_recent(reasons);
    let calls = rig.called(FileCall::Picture).len();
    rig.pass(LONG);
    rig.assert_no_picture();

    rig.rig.keys("down");
    assert_eq!(rig.asked(), None);
    rig.pass(logic::PICTURE_REST);
    rig.wait_picture(REPORTS[1]);
    assert_eq!(rig.called(FileCall::Picture)[calls..], [REPORTS[1]]);

    rig.rig.reopen();
    rig.rig.click_chip(Filter::Files);
    rig.offer_recent(reasons);
    rig.pass(LONG);
    rig.assert_no_picture();
    assert_eq!(rig.called(FileCall::Picture).len(), calls + 1);
}

#[gpui::test]
fn a_file_in_the_cloud_has_no_picture_and_says_so(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_with_pictures("launcher-picture-cloud", cx);
    let first = rig.show_first_picture();
    let calls = rig.called(FileCall::Picture);
    rig.mark_in_cloud(REPORTS[0]);
    rig.rig.keys("down");
    rig.pass(LONG);
    rig.assert_no_picture();
    assert_eq!(rig.kept(&first), (false, false));

    rig.rig
        .system
        .set(|world| world.file_in_cloud = Some(Ok(true)));
    rig.rig.keys("down");
    let in_cloud = Some(t!("launcher.section.in_cloud"));
    assert_ne!(
        rig.pane_text().unwrap().1,
        in_cloud,
        "its row is not marked"
    );
    rig.pass(logic::PICTURE_REST);
    assert!(!rig.wait_answer());
    assert_eq!(rig.pane_text(), Some((REPORTS[1].into(), in_cloud)));
    assert!(rig.bounds(PANE_ICON).is_some());
    assert_eq!(rig.called(FileCall::Picture), calls);
}

#[gpui::test]
fn a_mass_of_files_has_no_picture(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_with_pictures("launcher-picture-mass", cx);
    let best = rig.list_mass("clone");
    rig.select(&best);
    rig.pass(LONG);
    rig.assert_no_picture();
    assert!(rig.bounds(PANE_ICON).is_some());
}

#[gpui::test]
fn no_answer_about_a_picture_moves_anything(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_with_pictures("launcher-picture-shift", cx);
    rig.show_first_picture();
    let place = |rig: &mut FileRig| (rig.pane(), rig.drawn(NEW, "").expect("drawn"));
    let before = place(&mut rig);
    let image = rig.bounds(PANE_IMAGE).unwrap();
    assert_eq!(image, before.0[1], "the picture has the whole box");

    rig.rig
        .system
        .set(|world| world.file_held = Some(FileCall::Picture));
    rig.rig.keys("down");
    rig.pass(logic::PICTURE_REST);
    assert!(rig.bounds(PANE_ICON).is_some());
    assert_eq!(place(&mut rig), before, "while it is owed");
    rig.answer(|_| ());
    rig.wait_picture(REPORTS[0]);
    assert_eq!(place(&mut rig), before, "with another one");

    let refusals: [fn(&mut World); 2] = [
        |world| world.file_refusal = Some("no picture"),
        |world| world.file_in_cloud = Some(Err(std::io::ErrorKind::NotFound.into())),
    ];
    for (refuse, key) in refusals.into_iter().zip(["down", "up"]) {
        rig.rig.system.set(refuse);
        rig.rig.keys(key);
        rig.pass(logic::PICTURE_REST);
        assert!(!rig.wait_answer());
        let (_, note) = rig.pane_text().unwrap();
        assert_ne!(note, Some(t!("launcher.section.in_cloud")));
        assert!(rig.bounds(PANE_ICON).is_some());
        assert_eq!(place(&mut rig), before, "without one");
    }
}

#[gpui::test]
fn another_chip_and_a_dismissed_section_let_go_of_the_picture(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_with_pictures("launcher-picture-release", cx);
    let drawn = rig.show_first_picture();
    rig.rig.click_chip(Filter::All);
    rig.assert_no_picture();
    assert_eq!(rig.kept(&drawn), (false, false), "another chip");

    rig.rig.click_chip(Filter::Files);
    rig.pass(logic::PICTURE_REST);
    let drawn = rig.wait_picture(NEW);
    let surface = rig.rig.surface.clone();
    surface.update(&mut rig.rig.window, |surface, cx| {
        surface.shown = false;
        cx.notify();
    });
    rig.rig.window.run_until_parked();
    rig.assert_no_picture();
    assert_eq!(rig.kept(&drawn), (false, false), "dismissed");
    rig.pass(LONG);
    rig.assert_no_picture();

    rig.rig.reopen();
    rig.rig.click_chip(Filter::Files);
    rig.pass(logic::PICTURE_REST);
    let drawn = rig.wait_picture(NEW);
    let model = rig.rig.model.clone();
    let other = rig.rig.window.update(|window, cx| {
        let close: CloseSection = Rc::new(|_, _| {});
        cx.new(|cx| LauncherSection::new(model, close, Presentation::Centre, window, cx))
    });
    rig.rig.view = other.clone();
    surface.update(&mut rig.rig.window, |surface, _| surface.section = other);
    assert_eq!(rig.kept(&drawn), (false, false), "released");
    let model = rig.rig.model.clone();
    assert!(rig.rig.window.read(|cx| model.read(cx).picture()).is_none());
}

fn asks_for_no_picture(name: &str, shown: Presentation, cx: &mut TestAppContext) {
    let mut rig = FileRig::open_as(name, &FEW_APPS, true, false, shown, cx);
    rig.list_two_times();
    for key in ["down", "down", "up"] {
        rig.rig.keys(key);
        rig.pass(LONG);
        rig.assert_no_picture();
    }
    assert_eq!(rig.called(FileCall::Picture), [""; 0]);
}

#[gpui::test]
fn the_main_window_asks_for_no_picture(cx: &mut TestAppContext) {
    asks_for_no_picture("launcher-picture-window", Presentation::Window, cx);
}

#[gpui::test]
fn the_popover_asks_for_no_picture(cx: &mut TestAppContext) {
    asks_for_no_picture("launcher-picture-popover", Presentation::Popover, cx);
}

impl FileRig {
    /// Changes the file `name` on the disk and leaves its place in the list.
    fn rewrite(&self, name: &str, content: &str) {
        let path = self.dir.join("docs").join(name);
        let date = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::fs::write(&path, content).unwrap();
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(date).unwrap();
    }

    fn selected_size(&mut self) -> Option<u64> {
        self.view(|view| match &view.tiles[view.selected].kind {
            TileKind::File(file) => file.size,
            _ => None,
        })
    }

    /// Clicks refresh and waits for the answer that comes after the reading.
    #[track_caller]
    fn refresh_and_wait(&mut self) {
        let newest = self.newest();
        self.click_refresh();
        self.wait("the answer after the reading", |rig| {
            rig.newest() > newest && rig.is_answered(None) && !rig.looks_reading()
        });
        self.settle();
    }
}

#[gpui::test]
fn a_file_that_changed_gets_a_new_picture_and_one_that_did_not_keeps_it(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_with_pictures("launcher-picture-changed", cx);
    let first = rig.show_first_picture();
    let calls = rig.called(FileCall::Picture).len();
    rig.refresh_and_wait();
    rig.pass(LONG);
    assert!(Arc::ptr_eq(&rig.drawn_picture().0, &first.0));
    assert_eq!(rig.called(FileCall::Picture).len(), calls, "the same file");

    rig.rewrite(NEW, "more");
    (rig.rig.system).set(|world| world.file_held = Some(FileCall::Picture));
    rig.refresh_and_wait();
    assert_eq!((rig.selected(), rig.selected_size()), (NEW.into(), Some(4)));
    rig.pass(logic::PICTURE_REST);
    assert!(rig.bounds(PANE_ICON).is_some());
    // Looked at before the new one comes: the bytes of the test are the same, and so is their id.
    assert_eq!(rig.kept(&first), (false, false));
    rig.answer(|_| ());
    let second = rig.wait_picture(NEW);
    assert!(!Arc::ptr_eq(&first.0, &second.0));
    assert_eq!(rig.called(FileCall::Picture)[calls..], [NEW]);
}

#[gpui::test]
fn a_refresh_asks_again_for_a_picture_that_did_not_come(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_with_pictures("launcher-picture-again", cx);
    let in_cloud = Some(t!("launcher.section.in_cloud"));
    (rig.rig.system).set(|world| world.file_in_cloud = Some(Ok(true)));
    rig.list_two_times();
    rig.pass(logic::PICTURE_REST);
    assert!(!rig.wait_answer());
    assert_eq!(rig.pane_text().unwrap().1, in_cloud);
    let calls = rig.called(FileCall::Picture).len();

    (rig.rig.system).set(|world| world.file_in_cloud = Some(Ok(false)));
    rig.pass(LONG);
    assert_eq!(rig.pane_text().unwrap().1, in_cloud, "nobody asked");
    rig.click_refresh();
    assert_ne!(rig.pane_text().unwrap().1, in_cloud);
    rig.pass(logic::PICTURE_REST);
    rig.wait_picture(NEW);
    assert_ne!(rig.pane_text().unwrap().1, in_cloud);
    assert_eq!(rig.called(FileCall::Picture)[calls..], [NEW]);
}

#[gpui::test]
fn a_file_that_comes_first_by_itself_shows_no_picture_until_an_arrow_key(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_with_pictures("launcher-picture-came", cx);
    rig.list_offered();
    rig.rig.keys("down up");
    rig.pass(logic::PICTURE_REST);
    rig.wait_picture(REPORTS[0]);
    let calls = rig.called(FileCall::Picture).len();

    rig.make_offered("Newer.txt");
    rig.read_quietly();
    rig.wait_titles(&["Newer.txt", REPORTS[0], REPORTS[1]]);
    assert_eq!(rig.selected(), "Newer.txt");
    rig.pass(LONG);
    rig.assert_no_picture();
    rig.rig.keys("up");
    rig.pass(logic::PICTURE_REST);
    rig.wait_picture("Newer.txt");
    assert_eq!(rig.called(FileCall::Picture)[calls..], ["Newer.txt"]);
}

#[gpui::test]
fn an_arrow_key_shows_the_picture_of_the_only_file_but_not_of_a_later_one(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_with_pictures("launcher-picture-only", cx);
    std::fs::remove_file(rig.dir.join("docs").join(REPORTS[1])).unwrap();
    rig.read_quietly();
    rig.set_days(1);
    rig.rig.click_chip(Filter::Files);
    rig.wait_titles(&REPORTS[..1]);
    rig.settle();
    rig.pass(LONG);
    rig.assert_no_picture();
    rig.rig.keys("down");
    rig.pass(logic::PICTURE_REST);
    rig.wait_picture(REPORTS[0]);
    assert_eq!(rig.called(FileCall::Picture), [REPORTS[0]]);

    std::fs::remove_file(rig.dir.join("docs").join(REPORTS[0])).unwrap();
    rig.read_quietly();
    rig.wait_titles(&[]);
    rig.rig.keys("down");
    rig.make_offered("Newer.txt");
    rig.read_quietly();
    rig.wait_titles(&["Newer.txt"]);
    rig.pass(LONG);
    rig.assert_no_picture();
}

#[gpui::test]
fn a_package_has_no_picture(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_with_pictures("launcher-picture-package", cx);
    rig.list_two_times();
    let view = rig.rig.view.clone();
    view.update(&mut rig.rig.window, |view, cx| {
        if let TileKind::File(file) = &mut view.tiles[1].kind {
            Arc::make_mut(file).is_package = true;
        }
        cx.notify();
    });
    rig.rig.keys("down");
    assert_eq!(rig.selected(), REPORTS[0]);
    rig.pass(LONG);
    rig.assert_no_picture();
    assert!(rig.bounds(PANE_ICON).is_some());
}

#[gpui::test]
fn the_row_of_a_file_found_in_the_cloud_has_the_mark_while_selected(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_with_pictures("launcher-picture-mark", cx);
    rig.show_first_picture();
    (rig.rig.system).set(|world| world.file_in_cloud = Some(Ok(true)));
    let files = [NEW, REPORTS[0], REPORTS[1]];
    let marks = |rig: &mut FileRig| files.map(|name| rig.drawn(name, "-cloud").is_some());
    let rows = |rig: &mut FileRig| files.map(|name| rig.drawn(name, "").expect("drawn"));
    let before = rows(&mut rig);
    rig.rig.keys("down");
    assert_eq!(marks(&mut rig), [false; 3]);
    rig.pass(logic::PICTURE_REST);
    assert!(!rig.wait_answer());
    assert_eq!(marks(&mut rig), [false, true, false]);
    assert_eq!(rows(&mut rig), before);
    rig.rig.keys("down");
    assert_eq!(marks(&mut rig), [false; 3]);
    assert_eq!(rows(&mut rig), before);
}

// Elsewhere the error has another meaning.
#[cfg(target_os = "macos")]
#[gpui::test]
fn a_file_of_a_folder_in_the_cloud_is_marked_and_not_dragged(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_with_pictures("launcher-picture-cloud-folder", cx);
    rig.set_drag_out(true);
    let told = Err(std::io::Error::from_raw_os_error(11));
    (rig.rig.system).set(|world| world.file_in_cloud = Some(told));
    rig.list_two_times();
    rig.select(REPORTS[0]);
    assert!(rig.drawn(REPORTS[0], "-cloud").is_none());
    rig.pass(logic::PICTURE_REST);
    assert!(!rig.wait_answer());
    assert!(rig.drawn(REPORTS[0], "-cloud").is_some());
    let in_cloud = Some(t!("launcher.section.in_cloud"));
    assert_eq!(rig.pane_text(), Some((REPORTS[0].into(), in_cloud)));
    assert_eq!(rig.called(FileCall::Picture), [""; 0]);
    rig.pull(REPORTS[0]);
    assert!(!rig.is_dragging());
}

const REPORT_PDF: &str = "Report.pdf";
const INVOICE_PDF: &str = "Invoice.pdf";
const REPORT_TXT: &str = "Report.txt";
const PLAN_PDF: &str = "Old plan.pdf";
const PDFS: [&str; 3] = [REPORT_PDF, INVOICE_PDF, PLAN_PDF];
/// [`FileRig::make_newer`]'s minute of the day that [`FileRig::open_kinds`] sets, a few seconds
/// before its time.
const NOW: u64 = 143_413;
const DAY: u64 = 1440;

impl FileRig {
    /// Lists files alone, over `REPORT_PDF` of today, `INVOICE_PDF` and `REPORT_TXT` of yesterday,
    /// `PLAN_PDF` of months ago and `REPORTS` of `OF_2096`, the newest first.
    fn open_kinds(name: &str, cx: &mut TestAppContext) -> Self {
        Self::open_kinds_beside(name, &FEW_APPS, cx)
    }

    /// [`Self::open_kinds`] with these apps.
    fn open_kinds_beside(
        name: &str,
        apps: &[(&'static str, &'static str)],
        cx: &mut TestAppContext,
    ) -> Self {
        let mut rig = Self::open(name, apps, true, false, cx);
        rig.make_newer(REPORT_PDF, NOW);
        rig.make_newer(INVOICE_PDF, NOW - DAY);
        rig.make_newer(REPORT_TXT, NOW - DAY - 1);
        rig.make_newer(PLAN_PDF, 0);
        rig.read_new_files();
        rig.set_days(1257);
        rig.rig.click_chip(Filter::Files);
        rig
    }

    /// Reads the folder again and lets the section take the end of the reading.
    pub(super) fn read_new_files(&mut self) {
        self.refresh_folders();
        self.settle_disk();
        self.settle();
    }

    /// Types `text` in place of the one before and waits for the answer, made for `only`.
    #[track_caller]
    pub(super) fn type_anew(&mut self, text: &str, only: Option<Period>) {
        let view = self.rig.view.clone();
        self.rig
            .window
            .update(|window, cx| view.update(cx, |view, cx| view.clear(window, cx)));
        self.rig.window.simulate_input(text);
        self.wait(text, |rig| rig.is_answered(only));
    }

    /// Searches for `text` with its answer held back until [`Self::let_through`].
    #[track_caller]
    fn search_held_back(&mut self, text: &str, only: Option<Period>) {
        self.hold_back(only, |view, _, cx| view.search_for(text.into(), cx));
    }

    /// Whether the text is taken for a plain one, and so are the files that are asked for.
    fn is_plain(&mut self) -> bool {
        self.view(|view| {
            let is_all = view.answer.kind.is_none() && view.answer.between.is_none();
            view.asked == Asked::plain(view.filter, &view.query) && is_all
        })
    }

    fn has_best(&mut self) -> bool {
        let best = Row::FileHeading(FileHeading::Best);
        self.file_rows().contains(&best)
    }
}

#[gpui::test]
fn a_kind_in_the_text_lists_its_files_alone(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-asked-kind", cx);
    rig.type_anew("all pdf", None);
    assert_eq!(rig.titles(), PDFS);
    assert!(!rig.has_best());
    rig.type_anew("pdf report", None);
    assert_eq!(rig.titles(), [REPORT_PDF]);
    assert!(rig.has_best());

    rig.type_anew("\"pdf\" report", None);
    assert!(rig.is_plain());
    rig.type_anew("all pdf", None);
    rig.rig.click_chip(Filter::Apps);
    assert!(rig.is_plain());
    assert!(rig.titles().is_empty());
}

#[gpui::test]
fn under_all_a_phrase_lists_the_files_and_the_bars_of_files_alone(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-asked-all", cx);
    let yesterday = Some(Period::Yesterday);
    let read = |rig: &mut FileRig| {
        let tiles = rig.view(|view| {
            let tiles = view.tiles.iter();
            let tiles = tiles.map(|tile| (tile.key.clone(), tile.heading));
            tiles.collect::<Vec<_>>()
        });
        let chips = rig.view(|view| view.understood_chips("en"));
        let chips = chips.into_iter().map(|chip| (chip.text, chip.is_in_force));
        (tiles, rig.bars(), rig.only(), chips.collect::<Vec<_>>())
    };
    for (text, only, titles) in [
        ("pdf from yesterday", yesterday, &[INVOICE_PDF][..]),
        ("report from yesterday", yesterday, &[REPORT_TXT][..]),
        ("all pdf", None, &PDFS[..]),
    ] {
        rig.type_anew(text, only);
        assert_eq!(rig.titles(), titles, "{text}");
        let alone = read(&mut rig);
        assert!(rig.bounds(UNDERSTOOD).is_some(), "{text}");

        rig.rig.click_chip(Filter::All);
        rig.wait(text, |rig| rig.is_answered(only));
        assert_eq!(read(&mut rig), alone, "{text}");
        let rows = rig.view(|view| view.rows.keys()[..4].to_vec());
        let head = [Row::Heading(Group::Files), Row::Understood, Row::Strip];
        assert_eq!(rows[..3], head, "{text}");
        assert!(matches!(rows[3], Row::FileHeading(_)), "{text}");
        rig.assert_understood_row();
        let strip = rig.bounds(STRIP).expect("drawn");
        let row = rig.bounds(UNDERSTOOD).expect("drawn");
        assert_eq!(strip.top(), row.bottom() + px(tokens::GAP), "{text}");
        let (height, plain) = rig.view(|view| {
            let rows = view.rows.keys();
            let (layout, chip_rows) = (view.layout, view.chip_rows);
            let plain =
                logic::section_height(rows, layout, chip_rows, false, false, PhraseSize::default());
            (view.height(), plain)
        });
        assert_eq!(height, plain, "no room above the list");
        rig.rig.click_chip(Filter::Files);
    }
}

#[gpui::test]
fn under_all_a_typed_time_leaves_the_app_selected(cx: &mut TestAppContext) {
    let apps = [("daily", "Yesterday Report"), ("other", "Zed")];
    let mut rig = FileRig::open_kinds_beside("launcher-asked-app", &apps, cx);
    let yesterday = Some(Period::Yesterday);
    rig.rig.click_chip(Filter::All);
    rig.search_held_back("report yesterday", yesterday);
    assert_eq!(rig.selected(), "Yesterday Report");
    rig.let_through();
    assert_eq!(rig.titles(), ["Yesterday Report", REPORT_TXT]);
    assert_eq!(rig.is_drawn_chosen(Period::Yesterday), Some(true));
    assert_eq!(rig.selected(), "Yesterday Report");
    rig.rig.keys("enter");
    assert_eq!(rig.rig.launched(), ["daily"]);
}

#[gpui::test]
fn a_time_in_the_text_is_the_chosen_one(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-asked-time", cx);
    rig.type_anew("report from yesterday", Some(Period::Yesterday));
    assert_eq!(rig.titles(), [REPORT_TXT]);
    assert_eq!(rig.is_drawn_chosen(Period::Yesterday), Some(true));
    assert_eq!(rig.is_drawn_chosen(Period::Today), Some(false));
}

#[gpui::test]
fn a_text_of_one_word_is_only_a_name(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-asked-word", cx);
    std::fs::create_dir(rig.dir.join("docs").join("Documents")).unwrap();
    rig.make_newer("Yesterday.txt", 1);
    rig.read_new_files();
    for (text, first) in [("documents", "Documents"), ("yesterday", "Yesterday.txt")] {
        rig.type_anew(text, None);
        assert!(rig.is_plain(), "{text}");
        assert_eq!(rig.titles(), [first]);
        assert!(rig.has_best(), "{text}");
    }
    rig.type_anew("pdf", None);
    assert!(rig.is_plain() && rig.has_best());
    let mut titles = rig.titles();
    titles.sort();
    assert_eq!(titles, [INVOICE_PDF, PLAN_PDF, REPORT_PDF]);
}

#[gpui::test]
fn only_a_new_text_or_chip_brings_the_time_of_the_text_back(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-asked-again", cx);
    let (today, yesterday) = (Some(Period::Today), Some(Period::Yesterday));
    let choose_today = |rig: &mut FileRig| {
        rig.click_drawn(bar_id(Period::Today, ""));
        rig.wait("today", |rig| rig.is_answered(today));
        assert_eq!(rig.titles()[0], REPORT_PDF);
    };
    rig.type_anew("report from yesterday", yesterday);
    choose_today(&mut rig);
    rig.rig.window.simulate_input(" ");
    assert_eq!(rig.only(), yesterday, "a new text");
    rig.wait("the answer", |rig| rig.is_answered(yesterday));

    for filter in [Filter::All, Filter::Files] {
        choose_today(&mut rig);
        rig.rig.click_chip(filter);
        assert_eq!(rig.only(), yesterday, "a chip");
        rig.wait("the answer", |rig| rig.is_answered(yesterday));
    }

    choose_today(&mut rig);
    let newest = rig.newest();
    rig.make_newer("Report late.txt", NOW - 1);
    rig.read_new_files();
    rig.wait("the new file", |rig| {
        rig.titles() == [REPORT_PDF, "Report late.txt"]
    });
    assert!(rig.newest() > newest && rig.is_answered(today));

    rig.rig.keys("escape");
    let newest = rig.newest();
    rig.read_new_files();
    rig.wait("all times", |rig| {
        rig.newest() > newest && rig.is_answered(None)
    });
}

#[gpui::test]
fn a_new_opening_understands_the_text_that_stayed(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-asked-opening", cx);
    let (text, yesterday) = ("pdf from yesterday", Some(Period::Yesterday));
    rig.type_anew(text, yesterday);
    assert_eq!(rig.titles(), [INVOICE_PDF]);
    rig.rig.reopen();
    assert_eq!((rig.rig.filter(), rig.only()), (Filter::All, yesterday));
    assert_eq!(rig.view(|view| view.query.clone()), text);
    rig.wait("the answer", |rig| rig.is_answered(yesterday));
    assert_eq!(rig.titles(), [INVOICE_PDF]);
}

#[gpui::test]
fn escape_leads_from_the_time_of_the_text_to_all_files_and_a_blank_field(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-asked-escape", cx);
    rig.type_anew("files from yesterday", Some(Period::Yesterday));
    let yesterday = Row::FileHeading(FileHeading::Time(Period::Yesterday));
    assert_eq!(rig.titles(), [INVOICE_PDF, REPORT_TXT]);
    assert_eq!(rig.file_rows(), [yesterday, Row::File(0), Row::File(1)]);
    assert_eq!(rig.is_drawn_chosen(Period::Yesterday), Some(true));

    rig.rig.keys("escape");
    rig.wait("every file", |rig| rig.is_answered(None));
    let all = [
        REPORT_PDF,
        INVOICE_PDF,
        REPORT_TXT,
        PLAN_PDF,
        REPORTS[0],
        REPORTS[1],
    ];
    assert_eq!(rig.titles(), all);
    let bars = rig.bars();
    let headings: Vec<Row> = (bars.iter())
        .map(|bar| Row::FileHeading(FileHeading::Time(bar.period)))
        .collect();
    let mut rows = rig.file_rows();
    rows.retain(|row| matches!(row, Row::FileHeading(_)));
    assert_eq!((rows, bars.len()), (headings, 4));
    assert!(!bars.iter().any(|bar| bar.is_chosen));

    rig.rig.keys("escape");
    assert_eq!(rig.rig.state().0, "");
    assert_eq!(rig.rig.closed.get(), 0);
    rig.offer_recent([(Reason::Opened, 60), (Reason::Added, 60)]);
    rig.rig.keys("escape");
    assert_eq!(rig.rig.closed.get(), 1);
}

#[gpui::test]
fn no_answer_to_a_phrase_moves_the_list(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-asked-shift", cx);
    // The first request of the section, so no earlier one told it the day.
    rig.search_held_back("files from yesterday", Some(Period::Yesterday));
    assert!(rig.titles().is_empty() && rig.bars().is_empty());
    let room = rig.strip();
    let id = heading_id(Period::Yesterday);
    let heading = rig.bounds(id).expect("drawn");
    rig.let_through();
    assert_eq!(rig.titles(), [INVOICE_PDF, REPORT_TXT]);
    assert_eq!(rig.strip(), room);
    assert_eq!(rig.bounds(id).expect("drawn").top(), heading.top());

    rig.search_held_back("all pdf", None);
    rig.let_through();
    assert_eq!(rig.titles(), PDFS);
    let row = rig.drawn(REPORT_PDF, "").expect("drawn");
    rig.search_held_back("all pdf r", None);
    assert_eq!(rig.titles(), [REPORT_PDF]);
    assert_eq!(rig.drawn(REPORT_PDF, ""), Some(row), "before the answer");
    rig.let_through();
    assert_eq!(rig.titles(), [REPORT_PDF]);
    assert_eq!(rig.drawn(REPORT_PDF, ""), Some(row), "after the answer");
}

#[gpui::test]
fn without_a_search_a_phrase_chooses_no_time_and_keeps_its_kind(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-asked-off", cx);
    let docs = rig.dir.join("docs");
    rig.set(false, &[&docs]);
    rig.rig.window.simulate_input("pdf from yesterday");
    assert_eq!((rig.only(), rig.titles().len()), (None, 0));
    let is_heading = |row: &Row| matches!(row, Row::FileHeading(_));
    assert!(!rig.file_rows().iter().any(is_heading));
    assert_eq!(rig.rig.line(), Some(StateLine::FilesOff));

    rig.rig
        .window
        .update(|_, cx| cx.set_global(TestSettings(Settings::default())));
    rig.apply();
    assert_eq!(rig.file_state(), FileState::NotSetUp);
    rig.rig.window.simulate_input(" ");
    let kind = rig.view(|view| view.answer.kind);
    assert!(kind.is_some() && kind == rig.view(|view| view.asked.kind.as_ref().map(|k| k.value)));
    rig.set(true, &[&docs]);
    rig.wait_titles(&PDFS);
}

const UNDERSTOOD: &str = "launcher-understood";
pub(super) const KIND_CHIP: &str = "launcher-understood-kind";
pub(super) const TIME_CHIP: &str = "launcher-understood-time";

impl FileRig {
    /// The text of each chip of what was understood and whether it is filled, from the left; that
    /// they are drawn so, in one row between the chips and the strip, is checked.
    #[track_caller]
    fn understood(&mut self) -> Vec<(String, bool)> {
        let chips = self.view(|view| view.understood_chips("en"));
        let row = self.bounds(UNDERSTOOD).expect("the row");
        // The refresh button may have gone on in a row of its own.
        let filters = self.bounds("launcher-refresh").expect("drawn");
        assert_eq!(row.top(), filters.bottom() + px(tokens::GAP));
        assert_eq!(self.strip().top(), row.bottom() + px(tokens::GAP));
        assert_eq!(row.size.height, px(logic::CHIP_HEIGHT));
        let mut left = self.bounds("launcher-understood-name").unwrap().right();
        for id in [KIND_CHIP, TIME_CHIP] {
            let is_shown = chips.iter().any(|chip| chip.id == id);
            assert_eq!(self.bounds(id).is_some(), is_shown, "{id}");
        }
        for chip in &chips {
            let drawn = self.bounds(chip.id).unwrap();
            assert_eq!(drawn.left(), left + px(tokens::GAP), "{}", chip.id);
            assert_eq!((drawn.top(), drawn.bottom()), (row.top(), row.bottom()));
            assert!(drawn.right() <= row.right(), "{}", chip.id);
            left = drawn.right();
            let mut is_drawn = |state| self.bounds(format!("{}-{state}", chip.id).leak()).is_some();
            let (filled, outlined) = (is_drawn("filled"), is_drawn("outlined"));
            assert_eq!((filled, outlined), (chip.is_in_force, !chip.is_in_force));
        }
        chips
            .into_iter()
            .map(|chip| (chip.text, chip.is_in_force))
            .collect()
    }

    /// Checks that the row of what was understood is drawn once, as a row of the list, with its
    /// chips.
    #[track_caller]
    fn assert_understood_row(&mut self) {
        let rows = self.file_rows();
        let count = rows.iter().filter(|row| **row == Row::Understood).count();
        assert_eq!((count, self.view(|view| view.has_understood())), (1, false));
        let row = self.bounds(UNDERSTOOD).expect("drawn");
        assert_eq!(row.size.height, px(logic::CHIP_HEIGHT));
        for chip in self.view(|view| view.understood_chips("en")) {
            let drawn = self.bounds(chip.id).expect("drawn");
            assert_eq!((drawn.top(), drawn.bottom()), (row.top(), row.bottom()));
            assert!(drawn.left() >= row.left() && drawn.right() <= row.right());
        }
    }

    /// The height of the section without its list, and that at which the list is drawn.
    fn heights_above_list(&mut self) -> (f32, f32) {
        let above =
            self.view(|view| view.height() - logic::rows_height(view.rows.keys(), view.layout));
        (above, f32::from(self.strip().bottom()) + tokens::GAP)
    }
}

#[gpui::test]
fn the_kind_and_the_time_understood_are_shown_in_the_order_of_their_words(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-understood-order", cx);
    let yesterday = Some(Period::Yesterday);
    rig.type_anew("pdf report", None);
    assert_eq!(rig.understood(), [("pdf".into(), true)]);
    let chips = rig.view(|view| view.understood_chips("en"));
    assert_eq!(chips[0].icon, Some(Lucide::FileType));
    rig.type_anew("report from yesterday", yesterday);
    assert_eq!(rig.understood(), [("Yesterday".into(), true)]);
    rig.type_anew("yesterday pdf report", yesterday);
    let (pdf, time) = (("pdf".into(), true), ("Yesterday".into(), true));
    assert_eq!(rig.understood(), [time, pdf]);
    let labels = rig.view(|view| {
        let chips = view.understood_chips("en");
        chips
            .iter()
            .map(|chip| chip.label("en"))
            .collect::<Vec<_>>()
    });
    let expected = [
        "Yesterday. Search for these words in the name instead",
        "pdf. Search for these words in the name instead",
    ];
    assert_eq!(labels, expected);
}

#[gpui::test]
fn the_time_understood_is_outlined_while_another_or_none_is_chosen(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-understood-choice", cx);
    let chips = |is_filled| [("Yesterday".to_string(), is_filled), ("pdf".into(), true)];
    let places =
        |rig: &mut FileRig| [UNDERSTOOD, STRIP, TIME_CHIP, KIND_CHIP].map(|id| rig.bounds(id));
    rig.type_anew("yesterday pdf", Some(Period::Yesterday));
    assert_eq!(rig.understood(), chips(true));
    let before = places(&mut rig);
    rig.click_drawn(bar_id(Period::Today, ""));
    rig.wait("today", |rig| rig.is_answered(Some(Period::Today)));
    assert_eq!(rig.understood(), chips(false));
    assert_eq!(places(&mut rig), before, "another bar");

    rig.click_drawn(bar_id(Period::Yesterday, ""));
    rig.wait("yesterday", |rig| rig.is_answered(Some(Period::Yesterday)));
    assert_eq!(rig.understood(), chips(true));
    let view = rig.rig.view.clone();
    let mut set_mass = |mass: Option<logic::ChosenMass>| {
        rig.rig
            .window
            .update(|_, cx| view.update(cx, |view, _| view.answer.mass = mass));
        rig.redraw();
        rig.understood()
    };
    let mass = logic::ChosenMass {
        key: MassKey {
            folder: "/d".into(),
            minute: 0,
        },
        name: "d".into(),
        count: 1,
    };
    assert_eq!(set_mass(Some(mass)), chips(false), "a mass");
    assert_eq!(set_mass(None), chips(true));

    rig.rig.keys("escape");
    rig.wait("all times", |rig| rig.is_answered(None));
    assert_eq!(rig.understood(), chips(false));
    assert_eq!(places(&mut rig), before, "all times");
}

#[gpui::test]
fn nothing_understood_has_no_row(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-understood-none", cx);
    let drawn = |rig: &mut FileRig| [UNDERSTOOD, KIND_CHIP, TIME_CHIP].map(|id| rig.bounds(id));
    assert_eq!(drawn(&mut rig), [None; 3], "a blank field");
    for text in ["pdf", "report one", "\"pdf\" report"] {
        rig.type_anew(text, None);
        assert_eq!(drawn(&mut rig), [None; 3], "{text}");
    }
    rig.type_anew("pdf from yesterday", Some(Period::Yesterday));
    assert_eq!(rig.understood().len(), 2);
    rig.rig.click_chip(Filter::Apps);
    assert_eq!(drawn(&mut rig), [None; 3], "under Apps");
    rig.rig.click_chip(Filter::Files);
    assert_eq!(rig.understood().len(), 2);

    let docs = rig.dir.join("docs");
    let height = |rig: &mut FileRig| {
        rig.view(|view| {
            let plain = logic::section_height(
                view.rows.keys(),
                view.layout,
                view.chip_rows,
                false,
                false,
                PhraseSize::default(),
            );
            (view.height(), plain)
        })
    };
    let check = |rig: &mut FileRig, why: &str| {
        assert!(rig.view(|view| view.asked.kind.is_some()), "{why}");
        assert_eq!(drawn(rig), [None; 3], "{why}");
        let (height, plain) = height(rig);
        assert_eq!(height, plain, "{why}");
    };
    rig.set(false, &[&docs]);
    check(&mut rig, "the search off");
    rig.rig
        .window
        .update(|_, cx| cx.set_global(TestSettings(Settings::default())));
    rig.apply();
    assert_eq!(rig.file_state(), FileState::NotSetUp);
    check(&mut rig, "not set up");
}

#[gpui::test]
fn what_was_understood_has_its_room_before_any_answer(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-understood-shift", cx);
    rig.search_held_back("pdf report", None);
    assert!(rig.titles().is_empty() && rig.bars().is_empty());
    assert_eq!(rig.understood(), [("pdf".into(), true)]);
    let (row, strip) = (rig.bounds(UNDERSTOOD), rig.strip());
    let (_, list) = rig.heights_above_list();
    rig.let_through();
    assert_eq!(rig.titles(), [REPORT_PDF]);
    assert_eq!((rig.bounds(UNDERSTOOD), rig.strip()), (row, strip));
    let first = rig.drawn(REPORT_PDF, "").expect("drawn");
    assert_eq!(first.top(), px(list + logic::HEADING_HEIGHT));

    rig.search_held_back("pdf report ", None);
    assert_eq!(rig.drawn(REPORT_PDF, ""), Some(first), "before the answer");
    rig.let_through();
    assert_eq!(rig.drawn(REPORT_PDF, ""), Some(first), "after the answer");
}

#[gpui::test]
fn the_height_has_the_row_of_what_was_understood_in_the_launcher_window(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_centre("launcher-understood-centre", false, cx);
    rig.rig.click_chip(Filter::Files);
    rig.type_anew("pdf report", None);
    assert_eq!(rig.understood().len(), 1);
    let (above, drawn) = rig.heights_above_list();
    assert_eq!(above, drawn);
    let pane = rig.pane()[0];
    assert_eq!((pane.top(), pane.bottom()), (px(drawn), CENTRE.height));
}

#[gpui::test]
fn in_a_narrow_section_the_chips_are_cut_and_keep_one_row(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-understood-narrow", cx);
    let text = "presentations about the long name from the past week";
    rig.type_anew(text, None);
    let kind = "launcher-understood-kind-filled";
    rig.rig.fit(900.0);
    rig.understood();
    let whole = rig.bounds(kind).expect("drawn");
    for language in i18n::LANGUAGES {
        rig.rig
            .window
            .update(|_, cx| cx.set_global(ShownLocale(language.code)));
        rig.rig.fit(308.0);
        let chips = rig.understood();
        assert_eq!(chips[0].0, "presentations");
        let (above, drawn) = rig.heights_above_list();
        assert_eq!(above, drawn, "{}", language.code);
        if language.code == "en" {
            let cut = rig.bounds(kind).expect("drawn");
            assert!(cut.size.width < whole.size.width, "{cut:?}, {whole:?}");
            assert!(cut.size.width > px(40.0), "{cut:?}");
            assert_eq!(cut.size.height, whole.size.height, "one line");
        }
    }
}

impl FileRig {
    /// The text of the field, which must be the one that is searched for.
    #[track_caller]
    fn text(&mut self) -> String {
        self.rig.state().0
    }

    /// The chip of what was understood that has the keyboard.
    fn focused_chip(&mut self) -> Option<&'static str> {
        let view = self.rig.view.clone();
        self.rig.window.update(|window, cx| {
            let [kind, time] = &view.read(cx).understood_focus;
            let chips = [(KIND_CHIP, kind), (TIME_CHIP, time)];
            let mut focused = chips.iter().filter(|(_, focus)| focus.is_focused(window));
            focused.next().map(|(id, _)| *id)
        })
    }

    /// The keys from the field to the first chip of what was understood: past the filter chips and
    /// the refresh button.
    fn tabs_to_understood() -> String {
        "tab ".repeat(Filter::ALL.len() + 2).trim_end().to_string()
    }
}

#[gpui::test]
fn a_click_on_the_kind_takes_its_word_for_a_name(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-literal-kind", cx);
    rig.make_newer("Pdf report.txt", NOW - 2);
    rig.read_new_files();
    rig.type_anew("pdf report", None);
    assert_eq!(rig.titles(), [REPORT_PDF]);
    rig.rig.advance(OPEN_GUARD);
    assert!(!rig.holds(REPORT_PDF));
    let chip = rig.bounds(KIND_CHIP).expect("drawn").center();
    let (x, y) = (chip.x.into(), chip.y.into());
    rig.rig.click_number(2, x, y);
    assert_eq!(rig.text(), "pdf report", "the end of a double click");

    rig.rig.click_number(1, x, y);
    assert_eq!(rig.text(), "\"pdf\" report");
    assert!(rig.is_plain() && rig.rig.field_focused());
    assert_eq!(rig.bounds(UNDERSTOOD), None);
    let now = rig.rig.window.executor().now();
    assert!(rig.view(|view| view.guard.holds("any", now)), "every row");
    rig.wait("the answer", |rig| rig.is_answered(None));
    let titles = rig.titles();
    assert!(titles.contains(&"Pdf report.txt".into()), "{titles:?}");
    rig.type_anew("\"pdf\" report", None);
    assert_eq!(rig.titles(), titles, "as when typed");
}

#[gpui::test]
fn a_click_on_the_time_takes_its_word_for_a_name(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-literal-time", cx);
    let named = "Report yesterday.txt";
    rig.make_newer(named, 1);
    rig.read_new_files();
    for is_filled in [true, false] {
        rig.type_anew("report from yesterday", Some(Period::Yesterday));
        assert_eq!(rig.titles(), [REPORT_TXT]);
        if !is_filled {
            rig.click_drawn(bar_id(Period::Today, ""));
            rig.wait("today", |rig| rig.is_answered(Some(Period::Today)));
        }
        assert_eq!(rig.understood(), [("Yesterday".into(), is_filled)]);
        rig.click_drawn(TIME_CHIP);
        assert_eq!(rig.text(), "report from \"yesterday\"");
        assert_eq!((rig.only(), rig.bounds(UNDERSTOOD)), (None, None));
        rig.wait("the answer", |rig| rig.is_answered(None));
        assert_eq!(rig.titles(), [named]);
    }
}

#[gpui::test]
fn a_click_on_one_chip_leaves_the_other(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-literal-both", cx);
    rig.type_anew("yesterday pdf report", Some(Period::Yesterday));
    rig.click_drawn(KIND_CHIP);
    assert_eq!(rig.text(), "yesterday \"pdf\" report");
    assert_eq!(rig.only(), Some(Period::Yesterday));
    assert_eq!(rig.understood(), [("Yesterday".into(), true)]);
    rig.click_drawn(TIME_CHIP);
    assert_eq!(rig.text(), "\"yesterday\" \"pdf\" report");
    assert!(rig.is_plain() && rig.only().is_none());
    assert_eq!(rig.bounds(UNDERSTOOD), None);
}

#[gpui::test]
fn tab_reaches_the_chips_of_what_was_understood_and_enter_and_space_press_them(
    cx: &mut TestAppContext,
) {
    let mut rig = FileRig::open_kinds("launcher-literal-keys", cx);
    // Listed and not held at the press, so that the key could open it.
    let named = "Report yesterday.pdf";
    rig.make_newer(named, NOW - DAY - 2);
    rig.read_new_files();
    for key in ["enter", "space"] {
        rig.type_anew("pdf report from yesterday", Some(Period::Yesterday));
        assert_eq!(rig.titles(), [named]);
        rig.rig.advance(OPEN_GUARD);
        rig.rig.keys(&FileRig::tabs_to_understood());
        assert_eq!(rig.focused_chip(), Some(KIND_CHIP));
        rig.rig.keys("tab");
        assert_eq!(rig.focused_chip(), Some(TIME_CHIP));
        rig.rig.keys("tab");
        let first = rig.bars()[0].period;
        let view = rig.rig.view.clone();
        let is_on_bar = rig.rig.window.update(|window, cx| {
            let (period, focus) = &view.read(cx).bar_focus[0];
            *period == first && focus.is_focused(window)
        });
        assert!(is_on_bar, "the first bar");
        rig.rig.keys("shift-tab");
        assert!(!rig.holds(named));
        rig.rig.keys(key);
        assert_eq!(rig.text(), "pdf report from \"yesterday\"", "{key}");
        assert!(rig.rig.field_focused(), "{key}");
        rig.wait("the answer", |rig| rig.is_answered(None));
        assert_eq!(rig.titles(), [named], "{key}");
    }
    assert!(rig.called(FileCall::Look).is_empty(), "no file opened");
    assert_eq!(rig.rig.closed.get(), 0);
}

#[gpui::test]
fn a_chip_with_the_keyboard_that_goes_loses_no_key(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-literal-focus", cx);
    let docs = rig.dir.join("docs");
    let focus_kind = |rig: &mut FileRig| {
        rig.type_anew("pdf report", None);
        rig.rig.keys(&FileRig::tabs_to_understood());
        assert_eq!(rig.focused_chip(), Some(KIND_CHIP));
    };
    let search_for = |rig: &mut FileRig, text: &str| {
        let view = rig.rig.view.clone();
        rig.rig
            .window
            .update(|_, cx| view.update(cx, |view, cx| view.search_for(text.into(), cx)));
        rig.redraw();
    };
    focus_kind(&mut rig);
    search_for(&mut rig, "report from yesterday");
    assert!(rig.rig.field_focused(), "the other chip came");
    focus_kind(&mut rig);
    search_for(&mut rig, "report");
    assert!(rig.rig.field_focused(), "the row went");
    focus_kind(&mut rig);
    rig.set(false, &[&docs]);
    rig.redraw();
    assert!(rig.rig.field_focused(), "the search off");
}

#[gpui::test]
fn under_all_a_phrase_without_a_file_says_so_below_all_apps(cx: &mut TestAppContext) {
    let apps = [
        ("good", "Pdf zebra"),
        ("weak", "Paid off zebra"),
        ("late", "Zebra from yesterday"),
    ];
    for (shown, width) in [(Presentation::Window, 308.0), (Presentation::Centre, 616.0)] {
        let name = format!("launcher-understood-no-file-{width}");
        let mut rig = FileRig::open_as(&name, &apps, true, false, shown, cx);
        rig.rig.window.simulate_resize(size(px(width), px(900.0)));
        rig.make_newer(INVOICE_PDF, NOW - DAY);
        rig.read_new_files();
        rig.set_days(1257);
        let name = Row::Heading(Group::Files);

        rig.type_anew("pdf zebra", None);
        let head = [name.clone(), Row::Understood];
        let expected = [&apps_in_rows(&mut rig, 2)[..], &head, &NO_FILE].concat();
        rig.wait("a kind", |rig| rig.file_rows() == expected);
        assert_eq!(rig.titles(), ["Pdf zebra", "Paid off zebra"]);
        rig.assert_understood_row();
        rig.wait_searched_under(Filter::Files, "Files searched in: docs");

        let yesterday = Some(Period::Yesterday);
        rig.type_anew("zebra from yesterday", yesterday);
        let back = Row::FileHeading(FileHeading::Time(Period::Yesterday));
        let head = [&head[..], &[Row::Strip, back]].concat();
        let expected = [&[Row::Tiles(0..1)], &head[..], &NO_FILE].concat();
        rig.wait("a time", |rig| rig.file_rows() == expected);
        assert_eq!(rig.titles(), ["Zebra from yesterday"]);
        rig.assert_understood_row();

        rig.type_anew("pdf walrus", None);
        let line = Row::State(StateLine::NoMatch(Filter::All));
        let rows = [name, Row::Understood, line, Row::Searched { lines: 1 }];
        rig.wait("the line", |rig| rig.file_rows() == rows);
        rig.assert_understood_row();
    }
}

#[gpui::test]
fn under_all_the_height_has_the_row_of_what_was_understood(cx: &mut TestAppContext) {
    let apps = [
        ("good", "Pdf from yesterday"),
        ("weak", "Paid off from yesterday"),
        ("alone", "Pdf walrus"),
    ];
    for (shown, width) in [(Presentation::Window, 308.0), (Presentation::Centre, 616.0)] {
        let name = format!("launcher-understood-height-{width}");
        let mut rig = FileRig::open_as(&name, &apps, true, false, shown, cx);
        rig.rig.window.simulate_resize(size(px(width), px(900.0)));
        rig.make_newer(INVOICE_PDF, NOW - DAY);
        rig.read_new_files();
        rig.set_days(1257);
        rig.type_anew("pdf from yesterday", Some(Period::Yesterday));
        let titles = ["Pdf from yesterday", INVOICE_PDF, "Paid off from yesterday"];
        assert_eq!(rig.titles(), titles);
        assert!(rig.file_rows().contains(&Row::Strip));
        rig.assert_understood_row();
        assert_all_drawn(&mut rig, "with the strip");

        rig.type_anew("pdf walrus", None);
        rig.wait_searched_under(Filter::Files, "Files searched in: docs");
        let row = rig.bounds(UNDERSTOOD).expect("drawn");
        let line = rig.bounds("launcher-state").expect("drawn");
        assert_eq!(line.top(), row.bottom() + px(tokens::GAP));

        rig.search_held_back("walrus pdf", None);
        rig.redraw();
        assert_eq!(rig.file_rows().last(), Some(&Row::Understood));
        let height = rig.view(|view| view.height());
        let row = rig.bounds(UNDERSTOOD).expect("drawn");
        assert_eq!(row.bottom(), px(height), "no gap under the last row");
    }
}

#[gpui::test]
fn under_all_an_app_named_with_a_kind_opens_above_the_line_that_no_file_matches(
    cx: &mut TestAppContext,
) {
    let apps = [("excel", "Microsoft Excel"), ("other", "Zed")];
    let mut rig = FileRig::open("launcher-kind-app", &apps, true, false, cx);
    let head = [
        Row::Tiles(0..1),
        Row::Heading(Group::Files),
        Row::Understood,
    ];
    rig.search_held_back("microsoft excel", None);
    assert_eq!(rig.file_rows(), head, "the answer is owed");
    rig.let_through();
    let with_line = [&head[..], &NO_FILE].concat();
    rig.wait("the line", |rig| rig.file_rows() == with_line);
    rig.wait_searched_under(Filter::Files, "Files searched in: docs");
    assert_eq!(rig.titles(), ["Microsoft Excel"]);
    for keys in ["down", "up", "down"] {
        rig.rig.keys(keys);
        assert_eq!(rig.selected(), "Microsoft Excel", "{keys}");
    }

    rig.rig.click_chip(Filter::Files);
    rig.wait("under Files", |rig| rig.file_rows() == NO_FILE);
    rig.rig.click_chip(Filter::All);
    rig.wait("under All", |rig| rig.file_rows() == with_line);
    rig.rig.advance(OPEN_GUARD);
    rig.rig.keys("enter");
    assert_eq!(rig.rig.launched(), ["excel"]);
}

#[gpui::test]
fn under_all_weak_files_leave_the_apps_and_the_head_in_their_places(cx: &mut TestAppContext) {
    let apps = [("weak", "Reports pdf")];
    let mut rig = FileRig::open("launcher-weak-head", &apps, true, false, cx);
    rig.make_newer(REPORT_PDF, 0);
    rig.read_new_files();
    rig.search_held_back("repotr pdf", None);
    assert_eq!(rig.view(|view| view.tiles[0].group), Group::WeakMatches);
    let head = [
        Row::Tiles(0..1),
        Row::Heading(Group::Files),
        Row::Understood,
    ];
    assert_eq!(rig.file_rows(), head);
    rig.let_through();
    rig.wait("the file", |rig| rig.titles().len() == 2);
    assert_eq!(rig.view(|view| view.tiles[1].group), Group::WeakFiles);
    assert_eq!(rig.file_rows()[..3], head);
    assert!(rig.file_rows().contains(&Row::File(1)));
    assert!(!rig.holds("Reports pdf"), "the app did not move");
}

#[gpui::test]
fn under_all_a_click_on_a_chip_takes_its_words_for_a_name_and_moves_no_app(
    cx: &mut TestAppContext,
) {
    let apps = [("good", "Pdf from yesterday"), ("other", "Zed")];
    let mut rig = FileRig::open_kinds_beside("launcher-literal-all", &apps, cx);
    rig.rig.click_chip(Filter::All);
    rig.type_anew("pdf from yesterday", Some(Period::Yesterday));
    assert_eq!(rig.titles(), ["Pdf from yesterday", INVOICE_PDF]);
    let app = rig.bounds("launcher-Matches-good").expect("drawn");
    let row = rig.bounds(UNDERSTOOD).expect("drawn");
    for (chip, text, has_row) in [
        (TIME_CHIP, "pdf from \"yesterday\"", true),
        (KIND_CHIP, "\"pdf\" from \"yesterday\"", false),
    ] {
        rig.click_drawn(chip);
        assert_eq!(rig.text(), text);
        assert!(rig.rig.field_focused(), "{text}");
        assert_eq!(rig.only(), None, "{text}");
        rig.wait(text, |rig| rig.is_answered(None));
        assert_eq!(rig.titles(), ["Pdf from yesterday"], "{text}");
        assert_eq!(rig.bounds("launcher-Matches-good"), Some(app), "{text}");
        assert_eq!(rig.bounds(UNDERSTOOD), has_row.then_some(row), "{text}");
    }
}

#[gpui::test]
fn under_all_escape_leaves_the_time_then_the_text_then_the_launcher(cx: &mut TestAppContext) {
    let apps = [("good", "Files from yesterday"), ("other", "Zed")];
    let mut rig = FileRig::open_kinds_beside("launcher-escape-all", &apps, cx);
    rig.rig.click_chip(Filter::All);
    let text = "files from yesterday";
    rig.type_anew(text, Some(Period::Yesterday));
    let app = "Files from yesterday";
    assert_eq!(rig.titles(), [app, INVOICE_PDF, REPORT_TXT]);
    let chips = |rig: &mut FileRig| {
        let is_drawn = |state| format!("{TIME_CHIP}-{state}").leak() as &'static str;
        let (filled, outlined) = (is_drawn("filled"), is_drawn("outlined"));
        (rig.bounds(filled).is_some(), rig.bounds(outlined).is_some())
    };
    assert_eq!(chips(&mut rig), (true, false));
    let row = rig.bounds(UNDERSTOOD);

    rig.rig.keys("escape");
    assert_eq!((rig.text().as_str(), rig.only()), (text, None));
    rig.wait("every file", |rig| rig.is_answered(None));
    assert_eq!((rig.titles().len(), rig.selected().as_str()), (7, app));
    assert_eq!(chips(&mut rig), (false, true));
    assert_eq!(rig.bounds(UNDERSTOOD), row, "stays in its place");

    rig.rig.keys("escape");
    assert_eq!((rig.text().as_str(), rig.rig.closed.get()), ("", 0));
    assert_eq!(rig.bounds(UNDERSTOOD), None);

    rig.type_anew("all pdf", None);
    rig.assert_understood_row();
    rig.rig.keys("escape");
    assert_eq!((rig.text().as_str(), rig.rig.closed.get()), ("", 0));
    rig.rig.keys("escape");
    assert_eq!((rig.rig.filter(), rig.rig.closed.get()), (Filter::All, 1));
}

#[gpui::test]
fn under_all_a_chip_with_the_keyboard_that_leaves_the_view_or_the_list_loses_no_key(
    cx: &mut TestAppContext,
) {
    let mut rig = FileRig::open("launcher-literal-focus-all", &FEW_APPS, true, false, cx);
    let docs = rig.dir.join("docs");
    rig.rig.window.simulate_resize(size(px(616.0), px(500.0)));
    for number in 10..50 {
        rig.make_newer(&format!("Report {number}.pdf"), number);
    }
    rig.read_new_files();
    rig.set_days(1257);
    let focus_kind = |rig: &mut FileRig| {
        rig.type_anew("pdf report", None);
        assert_eq!(rig.titles().len(), 40);
        rig.settle();
        let tabs = (0..10).take_while(|_| {
            rig.rig.keys("tab");
            rig.focused_chip().is_none()
        });
        assert!(tabs.count() < 10, "the chip is reached");
        rig.redraw();
        assert_eq!(
            rig.focused_chip(),
            Some(KIND_CHIP),
            "and keeps the keyboard"
        );
    };
    focus_kind(&mut rig);
    rig.rig.keys("tab");
    let view = rig.rig.view.clone();
    let is_on_bar = rig.rig.window.update(|window, cx| {
        let (_, focus) = &view.read(cx).bar_focus[0];
        focus.is_focused(window)
    });
    assert!(is_on_bar, "the first bar comes after the chips");
    rig.rig.keys("shift-tab");
    rig.rig.keys(&["down"; 39].join(" "));
    let last = rig.titles().pop().unwrap();
    assert_eq!(rig.selected(), last, "every key came");
    assert_eq!(rig.focused_chip(), Some(KIND_CHIP));
    rig.rig.keys("enter");
    assert_eq!(rig.text(), "\"pdf\" report", "Enter presses the chip");
    assert!(rig.rig.field_focused() && rig.bounds(UNDERSTOOD).is_none());

    focus_kind(&mut rig);
    rig.set(false, &[&docs]);
    rig.redraw();
    assert_eq!(rig.bounds(UNDERSTOOD), None, "no search");
    assert!(rig.rig.field_focused());
}

#[gpui::test]
fn a_chip_does_nothing_while_an_input_method_composes(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-literal-composing", cx);
    rig.type_anew("pdf report", None);
    let field = rig.view(|view| view.search.clone());
    let compose = |rig: &mut FileRig, text: &str| {
        rig.rig.window.update(|window, cx| {
            field.update(cx, |field, cx| {
                field.replace_and_mark_text_in_range(None, text, None, window, cx);
            });
        });
        rig.redraw();
    };
    let press = |rig: &mut FileRig| {
        let view = rig.rig.view.clone();
        rig.rig.window.update(|window, cx| {
            view.update(cx, |view, cx| view.take_as_name(Part::Kind, window, cx));
        });
        let value = rig.rig.window.read(|cx| field.read(cx).value().to_string());
        (value, rig.view(|view| view.query.clone()))
    };
    compose(&mut rig, "s");
    let before = ("pdf reports".into(), "pdf report".into());
    assert_eq!(press(&mut rig), before);
    // Given up, a composition holds no press back.
    compose(&mut rig, "");
    let after = "\"pdf\" report".to_string();
    assert_eq!(press(&mut rig), (after.clone(), after));
}

const EARLY_PDF: &str = "Early.pdf";
const WEEK: &str = "files from the past week";
const MARCH: Period = Period::Month {
    month: 3,
    year: None,
};

impl FileRig {
    /// [`Self::open_kinds`] with `EARLY_PDF` of the third day of the month too.
    fn open_stretches(name: &str, cx: &mut TestAppContext) -> Self {
        let mut rig = Self::open_kinds(name, cx);
        rig.make_newer(EARLY_PDF, NOW - 10 * DAY);
        rig.read_new_files();
        rig
    }

    /// Types `text`, which names a stretch of time with no bar of its own, and waits for its files.
    #[track_caller]
    fn type_stretch(&mut self, text: &str) {
        self.type_anew(text, None);
        assert!(self.between().is_some(), "{text}");
    }

    fn between(&mut self) -> Option<Between> {
        self.view(|view| view.answer.between)
    }

    /// The period, the number and whether it is the chosen one, of each bar.
    fn counted_bars(&mut self) -> Vec<(Period, usize, bool)> {
        let bars = self.bars().into_iter();
        bars.map(|bar| (bar.period, bar.count, bar.is_chosen))
            .collect()
    }

    fn way_back(&mut self) -> String {
        assert!(self.bounds(BACK).is_some(), "drawn");
        self.view(|view| view.way_back_label("en"))
    }
}

#[gpui::test]
fn the_past_week_has_today_and_yesterday_under_their_headings(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_stretches("launcher-stretch-week", cx);
    rig.type_stretch(WEEK);
    assert_eq!(rig.titles(), [REPORT_PDF, INVOICE_PDF, REPORT_TXT]);
    let heading = |period| Row::FileHeading(FileHeading::Time(period));
    let rows = [
        heading(Period::Today),
        Row::File(0),
        heading(Period::Yesterday),
        Row::File(1),
        Row::File(2),
    ];
    assert_eq!(rig.file_rows(), rows);
    let bars = [(Period::Today, 1, false), (Period::Yesterday, 2, false)];
    assert_eq!(rig.counted_bars(), bars);
    assert_eq!(rig.bounds(BACK), None);
    assert_eq!(rig.understood(), [("Past 7 days".into(), true)]);
}

#[gpui::test]
fn the_current_month_has_all_its_days(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_stretches("launcher-stretch-month", cx);
    rig.type_stretch("pdf from march");
    assert_eq!(rig.titles(), [REPORT_PDF, INVOICE_PDF, EARLY_PDF]);
    let bars = [
        (Period::Today, 1, false),
        (Period::Yesterday, 1, false),
        (MARCH, 1, false),
    ];
    assert_eq!(rig.counted_bars(), bars);
    let chips = [("pdf".into(), true), ("March".into(), true)];
    assert_eq!(rig.understood(), chips);
}

#[gpui::test]
fn a_month_with_all_its_days_under_its_bar_is_the_chosen_one(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_stretches("launcher-stretch-exact", cx);
    let december = Period::Month {
        month: 12,
        year: Some(2099),
    };
    rig.type_anew("pdf from december", Some(december));
    assert_eq!(rig.between(), None);
    assert_eq!(rig.titles(), [PLAN_PDF]);
    assert_eq!(rig.is_drawn_chosen(december), Some(true));
    assert_eq!(rig.understood()[1], ("December 2099".into(), true));
    assert_eq!(rig.way_back(), super::super::files::all_times_label("en"));
    rig.click_drawn(BACK);
    rig.wait("all times", |rig| rig.is_answered(None));
    assert_eq!(rig.titles().len(), 4);
    assert_eq!(rig.understood()[1], ("December 2099".into(), false));
}

#[gpui::test]
fn last_month_seen_early_in_a_month_ends_with_its_last_day(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-stretch-last-month", cx);
    let first_of_march = days_from_civil(2100, 3, 1);
    rig.make_at("February.txt", local(first_of_march - 1, 23, 59));
    rig.make_at("March.txt", local(first_of_march, 0, 0));
    rig.read_new_files();
    rig.set_noon(first_of_march + 2);
    rig.type_stretch("files from last month");
    assert_eq!(rig.titles(), ["February.txt"]);
    let heading = Row::FileHeading(FileHeading::Time(Period::PastWeek));
    assert_eq!(rig.file_rows(), [heading, Row::File(0)]);
    assert_eq!(rig.counted_bars(), [(Period::PastWeek, 1, false)]);
    assert_eq!(rig.understood(), [("February".into(), true)]);
}

#[gpui::test]
fn a_bar_narrows_a_stretch_of_time_and_each_way_back_leads_to_it(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_stretches("launcher-stretch-bar", cx);
    rig.type_stretch(WEEK);
    let stretch = rig.between();
    let all = rig.titles();
    for is_escape in [false, true] {
        rig.click_drawn(bar_id(Period::Yesterday, ""));
        rig.wait("yesterday", |rig| rig.is_answered(Some(Period::Yesterday)));
        assert_eq!(rig.titles(), [INVOICE_PDF, REPORT_TXT]);
        assert_eq!(rig.is_drawn_chosen(Period::Yesterday), Some(true));
        assert_eq!(rig.understood(), [("Past 7 days".into(), true)]);
        assert_eq!((rig.way_back().as_str(), rig.between()), ("Back", stretch));
        match is_escape {
            true => rig.rig.keys("escape"),
            false => rig.click_drawn(BACK),
        }
        rig.wait("the stretch", |rig| rig.is_answered(None));
        assert_eq!((rig.titles(), rig.between()), (all.clone(), stretch));
        assert_eq!(rig.text(), WEEK);
    }
    rig.rig.keys("escape");
    assert_eq!((rig.text().as_str(), rig.between()), ("", None));
    assert_eq!(rig.rig.closed.get(), 0);
}

#[gpui::test]
fn a_time_of_days_shows_its_dates_and_a_bar_narrows_it(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_stretches("launcher-stretch-days", cx);
    let today = rig.view(|view| view.answer.times.today());
    // Day 0 was a Thursday.
    let weekday = [
        "thursday",
        "friday",
        "saturday",
        "sunday",
        "monday",
        "tuesday",
        "wednesday",
    ][(today - 1).rem_euclid(7) as usize];
    rig.type_stretch(&format!("files since {weekday}"));
    let all = [REPORT_PDF, INVOICE_PDF, REPORT_TXT];
    assert_eq!(rig.titles(), all);
    let bars = [(Period::Today, 1, false), (Period::Yesterday, 2, false)];
    assert_eq!(rig.counted_bars(), bars);
    assert_eq!(rig.bounds(BACK), None);
    let (yesterday, today) = (
        times::days_text(today - 1, today - 1),
        times::days_text(today, today),
    );
    let dates = format!("{yesterday} – {today}");
    assert_eq!(rig.understood(), [(dates.clone(), true)]);

    rig.click_drawn(bar_id(Period::Yesterday, ""));
    rig.wait("yesterday", |rig| rig.is_answered(Some(Period::Yesterday)));
    assert_eq!(rig.titles(), [INVOICE_PDF, REPORT_TXT]);
    assert_eq!(rig.understood(), [(dates, true)]);
    rig.click_drawn(BACK);
    rig.wait("the days", |rig| rig.is_answered(None));
    assert_eq!(rig.titles(), all);

    rig.type_stretch(&format!("pdf on {weekday}"));
    assert_eq!(rig.titles(), [INVOICE_PDF]);
    let chips = [("pdf".into(), true), (yesterday, true)];
    assert_eq!(rig.understood(), chips);
}

#[gpui::test]
fn on_a_new_day_a_stretch_of_time_moves_and_is_asked_for_once(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-stretch-day", cx);
    let (oldest, talk) = ("Oldest.txt", "Talk.pptx");
    rig.make_newer(oldest, NOW - 7 * DAY);
    // Tomorrow counts as today, so it is in the week from the day before its own.
    rig.make_newer(talk, NOW + 3 * DAY);
    rig.read_new_files();
    rig.type_stretch(WEEK);
    let files = [REPORT_PDF, INVOICE_PDF, REPORT_TXT, oldest];
    assert_eq!(rig.titles(), files);
    let next_day = |rig: &mut FileRig, days: u64, expected: &[&str]| {
        let (newest, before) = (rig.newest(), rig.between());
        rig.redraw();
        assert_eq!(rig.newest(), newest, "the same day");
        rig.set_days(days);
        rig.redraw();
        assert_eq!(rig.newest(), newest + 1);
        assert_ne!(rig.between(), before);
        rig.wait("the answer of the new day", |rig| rig.is_answered(None));
        assert_eq!(rig.titles(), expected);
        rig.redraw();
        assert_eq!(rig.newest(), newest + 1, "asked once");
    };
    next_day(&mut rig, 1258, &files[..3]);

    rig.type_stretch("presentations from the past week");
    assert!(rig.titles().is_empty());
    next_day(&mut rig, 1259, &[talk]);
}

#[gpui::test]
fn no_file_of_another_stretch_of_time_stands_in(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_stretches("launcher-stretch-late", cx);
    // The same kind and no name in all of them: only the time differs.
    for (text, only) in [
        ("pdf from march", None),
        ("pdf from yesterday", Some(Period::Yesterday)),
    ] {
        rig.type_anew(text, only);
        assert!(!rig.titles().is_empty(), "{text}");
        rig.search_held_back("pdf from the past week", None);
        assert!(rig.titles().is_empty(), "after {text}");
        let today = FileHeading::Time(Period::Today);
        assert_eq!(rig.view(|view| view.answer.count("", today)), None);
        rig.let_through();
        assert!(rig.is_answered(None) && rig.between().is_some());
        assert_eq!(rig.titles(), [REPORT_PDF, INVOICE_PDF]);
    }
}

#[gpui::test]
fn a_stretch_of_time_is_kept_while_there_is_no_search(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_stretches("launcher-stretch-off", cx);
    let docs = rig.dir.join("docs");
    let files = [REPORT_PDF, INVOICE_PDF, EARLY_PDF];
    rig.type_stretch("pdf from march");
    let stretch = rig.between();
    assert_eq!(rig.titles(), files);
    let is_back = |rig: &mut FileRig| rig.is_answered(None) && rig.titles() == files;

    rig.set(false, &[&docs]);
    assert_eq!(rig.file_state(), FileState::Off);
    assert_eq!(rig.between(), stretch);
    rig.set(true, &[&docs]);
    rig.wait("the files again", is_back);
    assert_eq!(rig.between(), stretch);

    rig.rig
        .window
        .update(|_, cx| cx.set_global(TestSettings(Settings::default())));
    rig.apply();
    assert_eq!(rig.file_state(), FileState::NotSetUp);
    rig.rig.window.simulate_input(" ");
    assert_eq!((rig.between(), rig.newest()), (stretch, 0), "not asked");
    rig.set(true, &[&docs]);
    rig.wait("the files once more", is_back);
    assert_eq!(rig.between(), stretch);
}

#[gpui::test]
fn a_click_on_a_stretch_of_time_takes_its_words_for_a_name(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-stretch-literal", cx);
    let named = "Report march.txt";
    rig.make_newer(named, 1);
    rig.read_new_files();
    rig.type_stretch("report from march");
    assert_eq!(rig.titles(), [REPORT_PDF, REPORT_TXT]);
    rig.click_drawn(TIME_CHIP);
    assert_eq!(rig.text(), "report from \"march\"");
    assert_eq!((rig.only(), rig.between()), (None, None));
    assert_eq!(rig.bounds(UNDERSTOOD), None);
    rig.wait("the answer", |rig| rig.is_answered(None));
    assert_eq!(rig.titles(), [named]);
}

#[gpui::test]
fn the_way_back_from_a_mass_leads_to_the_stretch_of_time_it_was_chosen_in(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_kinds("launcher-stretch-mass", cx);
    std::fs::create_dir(rig.dir.join("docs").join("clone")).unwrap();
    for number in 0..MASS {
        rig.make_newer(&format!("clone/Shot {number}.png"), NOW - DAY - 2);
    }
    rig.read_new_files();
    rig.type_stretch(WEEK);
    rig.rig.advance(OPEN_GUARD);
    let week = Some(("Past 7 days".into(), true));
    let stretch = rig.between();
    let (all, rows, bars) = (rig.titles(), rig.file_rows(), rig.counted_bars());
    let best = rig.mass().expect("listed");
    assert_eq!(all, [REPORT_PDF, INVOICE_PDF, REPORT_TXT, &best]);
    let counts = [
        (Period::Today, 1, false),
        (Period::Yesterday, 2 + MASS, false),
    ];
    assert_eq!(bars, counts);

    // Its row is below the others, and out of view.
    rig.select(&best);
    rig.spread(&best);
    assert!(rig.titles().iter().all(|title| title.starts_with("Shot ")));
    let number = rig.view(|view| view.answer.count("", FileHeading::Mass));
    assert_eq!(number, Some(MASS));
    assert!(rig.bounds("launcher-heading-Mass-count").is_some());
    assert_eq!(rig.understood().pop(), week);
    assert!(rig.bounds(MASS_BACK).is_some());
    assert_eq!(rig.view(|view| view.way_back_label("en")), "Back");
    assert_eq!((rig.only(), rig.between()), (None, stretch));

    rig.click_drawn(MASS_BACK);
    rig.wait("the stretch", |rig| rig.is_answered(None));
    rig.assert_no_mass("the way back");
    assert_eq!((rig.titles(), rig.file_rows()), (all, rows));
    assert_eq!((rig.counted_bars(), rig.between()), (bars, stretch));
    assert_eq!((rig.understood().pop(), rig.text().as_str()), (week, WEEK));
}

const FILM_SCRIPT: &str = "Film script.docx";
const DECEMBER_BUDGET: &str = "December budget.xlsx";

impl FileRig {
    /// [`Self::open_kinds`] with `DECEMBER_BUDGET` of today, `FILM_SCRIPT` of yesterday and
    /// "Budget.txt" of the day before.
    fn open_named_like_phrases(name: &str, cx: &mut TestAppContext) -> Self {
        let mut rig = Self::open_kinds(name, cx);
        rig.make_newer(DECEMBER_BUDGET, NOW - 2);
        rig.make_newer(FILM_SCRIPT, NOW - DAY - 2);
        rig.make_newer("Budget.txt", NOW - 2 * DAY);
        rig.read_new_files();
        rig
    }

    fn is_whole(&mut self) -> bool {
        self.view(|view| view.asked.is_whole)
    }

    /// Whether each chip of what was understood is filled.
    fn filled(&mut self) -> Vec<bool> {
        let chips = self.view(|view| view.understood_chips("en"));
        chips.into_iter().map(|chip| chip.is_in_force).collect()
    }
}

const DECEMBER: Period = Period::Month {
    month: 12,
    year: Some(2099),
};

#[gpui::test]
fn a_file_named_like_a_phrase_about_a_time_is_found(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_named_like_phrases("launcher-whole-time", cx);
    for filter in [Filter::All, Filter::Files] {
        rig.rig.click_chip(filter);
        rig.type_anew("december budget", None);
        assert_eq!(rig.titles(), [DECEMBER_BUDGET], "{filter:?}");
        assert_eq!(rig.filled(), [false], "{filter:?}");
        assert!(rig.bounds("launcher-understood-time-outlined").is_some());
        assert_eq!(rig.counted_bars(), [(Period::Today, 1, false)]);
        assert!(rig.has_best(), "{filter:?}");
    }

    // The time that still runs is asked for as a stretch.
    rig.make_newer("March invoice.txt", 1);
    rig.read_new_files();
    rig.type_anew("march invoice.txt", None);
    assert_eq!(rig.titles(), ["March invoice.txt"]);
    assert_eq!((rig.filled(), rig.between()), (vec![false], None));
    assert_eq!(rig.counted_bars(), [(DECEMBER, 1, false)]);
}

#[gpui::test]
fn a_file_named_like_a_phrase_about_a_kind_is_found(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_named_like_phrases("launcher-whole-kind", cx);
    for filter in [Filter::Files, Filter::All] {
        rig.rig.click_chip(filter);
        rig.type_anew("film script", None);
        assert_eq!(rig.titles(), [FILM_SCRIPT], "{filter:?}");
        assert_eq!(rig.filled(), [false], "{filter:?}");
        assert!(rig.bounds("launcher-understood-kind-outlined").is_some());
    }
}

#[gpui::test]
fn a_phrase_with_a_file_is_not_taken_for_a_name(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_named_like_phrases("launcher-whole-not", cx);
    rig.make_newer("Script.mp4", 1);
    rig.make_newer("Old budget.txt", 2);
    rig.read_new_files();
    rig.type_anew("film script", None);
    assert_eq!(
        (rig.titles(), rig.filled()),
        (vec!["Script.mp4".into()], vec![true])
    );
    rig.type_anew("december budget", Some(DECEMBER));
    assert_eq!(rig.titles(), ["Old budget.txt"]);
    assert_eq!(rig.filled(), [true]);

    // Another time chosen by the user is a part of the phrase, not of the name.
    rig.rig.keys("escape");
    rig.wait("all times", |rig| rig.is_answered(None));
    assert_eq!(rig.titles().len(), 3);
    assert!(!rig.is_whole());
}

#[gpui::test]
fn a_file_for_the_phrase_that_comes_later_ends_the_search_by_name(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_named_like_phrases("launcher-whole-ends", cx);
    rig.type_anew("december budget", None);
    assert!(rig.is_whole());
    rig.make_newer("Old budget.txt", 2);
    rig.read_new_files();
    rig.wait_titles(&["Old budget.txt"]);
    assert!(rig.is_answered(Some(DECEMBER)) && !rig.is_whole());
    assert_eq!(rig.filled(), [true]);

    // It turns out to be gone.
    let gone = rig.dir.join("docs").join("Old budget.txt");
    rig.search.forget(&gone);
    rig.wait_titles(&[DECEMBER_BUDGET]);
    assert!(rig.is_answered(None) && rig.is_whole());
    let gone = rig.dir.join("docs").join(DECEMBER_BUDGET);
    rig.search.forget(&gone);
    rig.wait("the phrase", |rig| rig.is_answered(Some(DECEMBER)));
    assert_eq!((rig.titles().len(), rig.filled()), (0, vec![true]));
}

#[gpui::test]
fn neither_a_file_for_the_phrase_nor_for_the_name_shows_the_phrase(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_slow("launcher-whole-none", cx);
    rig.settle_disk();
    rig.pass_some_time();
    let walks = rig.walks();
    rig.rig.window.simulate_input("film walrus");
    let rows = [
        Row::Heading(Group::Files),
        Row::Understood,
        Row::State(StateLine::NoMatch(Filter::All)),
        Row::Searched { lines: 1 },
    ];
    rig.wait("the line", |rig| rig.file_rows() == rows);
    assert_eq!((rig.is_whole(), rig.filled()), (false, vec![true]));
    rig.settle_disk();
    rig.settle();
    assert_eq!(rig.walks(), walks + 1, "one look for both");
    assert_eq!(rig.file_rows(), rows);
}

#[gpui::test]
fn files_found_by_the_name_do_not_cancel_the_second_look(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_slow("launcher-whole-look", cx);
    let (old, new) = ("Invoice December 2025.pdf", "invoice-4711.pdf");
    rig.make_newer(old, NOW - 2);
    rig.read_new_files();
    rig.set_days(1257);
    rig.pass_some_time();
    let walks = rig.walks();
    // Saved after the last reading.
    rig.make_newer(new, 1);
    rig.disk.set(|world| world.stuck_walks = vec!["docs"]);
    rig.type_anew("invoice december", None);
    assert_eq!((rig.titles(), rig.is_whole()), (vec![old.into()], true));
    rig.wait_standing();
    rig.settle();
    assert_eq!(rig.titles(), [old]);
    assert_eq!(rig.rig.line(), None, "a file is listed");

    rig.disk.set(|world| world.stuck_walks.clear());
    rig.wait_titles(&[new]);
    assert!(rig.is_answered(Some(DECEMBER)) && !rig.is_whole());
    assert_eq!(rig.filled(), [true]);
    rig.settle_disk();
    rig.settle();
    assert_eq!(rig.walks(), walks + 1);
}

#[gpui::test]
fn files_found_by_the_name_have_the_folders_looked_at_once(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_slow("launcher-whole-look-once", cx);
    rig.make_newer(FILM_SCRIPT, 0);
    rig.read_new_files();
    rig.pass_some_time();
    let walks = rig.walks();
    rig.type_anew("film script", None);
    rig.wait("the look", |rig| rig.walks() == walks + 1);
    rig.settle_disk();
    rig.settle();
    let (newest, looked) = (rig.newest(), rig.view(|view| view.looked_at));
    assert!(looked.is_some());
    rig.rig.advance(Duration::from_secs(1));
    rig.pass_some_time();
    rig.read_new_files();
    rig.wait("another answer", |rig| {
        rig.newest() > newest && rig.is_answered(None)
    });
    rig.settle_disk();
    rig.settle();
    assert_eq!(
        (rig.titles(), rig.is_whole()),
        (vec![FILM_SCRIPT.into()], true)
    );
    assert_eq!(rig.view(|view| view.looked_at), looked);
    assert_eq!(rig.walks(), walks + 2, "the look and the refresh");
}

#[gpui::test]
fn no_second_look_for_a_time_or_a_mass_chosen_among_files_found_by_the_name(
    cx: &mut TestAppContext,
) {
    let mut rig = FileRig::open_named_like_phrases("launcher-whole-look-chosen", cx);
    rig.type_anew("december budget", None);
    // As if no look was made yet.
    let wants = |rig: &mut FileRig, only, mass| {
        let view = rig.rig.view.clone();
        view.update(&mut rig.rig.window, |view, _| {
            (view.looked_at, view.answer.only, view.answer.mass) = (None, only, mass);
            view.answer.results = Arc::new(FileResults {
                only: view.answer.wanted(),
                ..(*view.answer.results).clone()
            });
            assert!(view.answer.is_for(&view.asked.name) && view.asked.is_whole);
            view.wants_look()
        })
    };
    assert!(wants(&mut rig, None, None));
    assert!(!wants(&mut rig, Some(Period::Today), None));
    let mass = logic::ChosenMass {
        key: MassKey {
            folder: rig.dir.join("docs"),
            minute: 0,
        },
        name: "docs".into(),
        count: 21,
    };
    assert!(!wants(&mut rig, None, Some(mass)));
}

#[gpui::test]
fn nothing_is_said_of_a_phrase_before_the_name_was_searched_too(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_named_like_phrases("launcher-whole-early", cx);
    let next = rig.newest() + 1;
    search_tests::hold_answer(&rig.search, next);
    let view = rig.rig.view.clone();
    rig.rig.window.update(|_, cx| {
        view.update(cx, |view, cx| view.search_for("film script".into(), cx));
    });
    assert_eq!(rig.newest(), next, "one request");
    rig.settle();
    assert_eq!((rig.rig.line(), rig.titles().len()), (None, 0));
    let lines = Rc::new(std::cell::RefCell::new(Vec::new()));
    let _seen = rig.rig.window.update(|_, cx| {
        let lines = lines.clone();
        cx.observe(&view, move |view, cx| {
            let rows = view.read(cx).rows.keys();
            let is_line = |row: &&Row| matches!(row, Row::State(_));
            lines
                .borrow_mut()
                .extend(rows.iter().find(is_line).cloned());
        })
    });
    search_tests::release(&rig.search);
    rig.wait_titles(&[FILM_SCRIPT]);
    assert_eq!(*lines.borrow(), []);
    assert_eq!(rig.newest(), next, "still one request");
}

#[gpui::test]
fn a_phrase_in_quotes_is_a_name_from_the_start(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_named_like_phrases("launcher-whole-quotes", cx);
    for (text, titles) in [
        ("\"film script\"", &[FILM_SCRIPT][..]),
        ("\"december\" budget", &[DECEMBER_BUDGET]),
        ("\"film\" walrus", &[]),
    ] {
        rig.type_anew(text, None);
        assert_eq!(rig.titles(), titles, "{text}");
        assert!(rig.is_plain(), "{text}");
        assert!(!rig.view(|view| view.answer.results.is_whole), "{text}");
    }
}

#[gpui::test]
fn files_found_by_the_name_do_not_stand_in_for_another_text(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_named_like_phrases("launcher-whole-old", cx);
    for (text, title, only) in [
        ("film script", FILM_SCRIPT, None),
        ("december budget", DECEMBER_BUDGET, Some(DECEMBER)),
    ] {
        rig.type_anew(text, None);
        assert_eq!(rig.titles(), [title]);
        rig.search_held_back(&format!("{text} "), only);
        assert!(rig.titles().is_empty(), "{text}");
        assert_eq!((rig.is_whole(), rig.rig.line()), (false, None), "{text}");
        rig.let_through();
        assert_eq!((rig.titles(), rig.is_whole()), (vec![title.into()], true));
    }
}

#[gpui::test]
fn bars_escape_and_chips_work_on_files_found_by_the_name(cx: &mut TestAppContext) {
    let mut rig = FileRig::open_named_like_phrases("launcher-whole-controls", cx);
    let late = "Late december budget.txt";
    rig.make_newer(late, NOW - DAY);
    rig.read_new_files();
    rig.type_anew("december budget", None);
    assert_eq!(rig.titles(), [DECEMBER_BUDGET, late]);
    let yesterday = Some(Period::Yesterday);
    rig.click_drawn(bar_id(Period::Yesterday, ""));
    rig.wait("yesterday", |rig| rig.is_answered(yesterday));
    let bars = [(Period::Today, 1, false), (Period::Yesterday, 1, true)];
    assert_eq!(
        (rig.titles(), rig.counted_bars()),
        (vec![late.into()], bars.into())
    );
    assert_eq!((rig.is_whole(), rig.filled()), (true, vec![false]));

    // A new index leaves the choice.
    let newest = rig.newest();
    rig.read_new_files();
    rig.wait("yesterday again", |rig| {
        rig.newest() > newest && rig.is_answered(yesterday)
    });
    assert_eq!((rig.titles(), rig.is_whole()), (vec![late.into()], true));

    rig.rig.keys("escape");
    rig.wait("all times", |rig| rig.is_answered(None));
    assert_eq!(rig.titles(), [DECEMBER_BUDGET, late]);
    assert_eq!(
        (rig.is_whole(), rig.rig.state().0),
        (true, "december budget".into())
    );

    rig.click_drawn(TIME_CHIP);
    rig.wait("the quotes", |rig| rig.is_answered(None));
    assert_eq!(rig.rig.state().0, "\"december\" budget");
    assert_eq!(rig.titles(), [DECEMBER_BUDGET, late]);
    assert!(rig.is_plain());

    rig.type_anew("december budget", None);
    rig.rig.keys("escape");
    assert_eq!(rig.rig.state().0, "", "no time was chosen");
}
