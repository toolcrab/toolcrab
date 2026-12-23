//! The section over a file search of its own: real files, both services on threads of their own.

use std::path::PathBuf;
use std::thread;

use toolcrab_core::testing::TempDir;

use super::*;
use crate::service::files::roots::FolderState;
use crate::service::files::service::tests::FakeDisk;
use crate::service::launcher::tests::{FileCall, World, wait_for};

struct FileRig {
    rig: Rig,
    files: Arc<Files>,
    search: Arc<FileSearch>,
    disk: FakeDisk,
    dir: TempDir,
}

impl Drop for FileRig {
    fn drop(&mut self) {
        self.search.stop();
        self.files.stop();
        self.disk.set(|world| world.stuck_walks.clear());
        self.rig.system.set(|world| world.file_held = None);
    }
}

const REPORTS: [&str; 2] = ["Report one.txt", "Report two.txt"];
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
    fn open(
        name: &str,
        apps: &[(&'static str, &'static str)],
        on: bool,
        stuck: bool,
        cx: &mut TestAppContext,
    ) -> Self {
        cx.executor().allow_parking();
        let (disk, dir) = (FakeDisk::default(), TempDir::new(&format!("{name}-files")));
        if stuck {
            disk.set(|world| world.stuck_walks = vec!["docs"]);
        }
        let docs = dir.join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        for file in REPORTS {
            // One date for all, as the newer goes first; in the future, as the later of the dates of
            // creation and change counts.
            let date = std::time::UNIX_EPOCH + Duration::from_secs(4_000_000_000);
            let file = std::fs::File::create(docs.join(file)).unwrap();
            file.set_modified(date).unwrap();
        }
        let files = Arc::new(Files::new(Box::new(disk.clone())));
        files.start();
        let settings = settings(on, &[&docs]);
        let system = FakeSystem::new(apps);
        let (shown, files_too) = (Presentation::Window, files.clone());
        let mut rig = Rig::open_with(name, system, files_too, settings, shown, cx);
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
    fn apply(&mut self) {
        let files = self.files.clone();
        self.rig.window.update(|_, cx| {
            host::section::<crate::LauncherSettings>(cx, crate::ID).apply(&files);
            cx.refresh_windows();
        });
        self.rig.window.run_until_parked();
    }

    fn set(&mut self, on: bool, folders: &[&Path]) {
        let settings = settings(on, folders);
        self.rig
            .window
            .update(|_, cx| cx.set_global(TestSettings(settings)));
        self.apply();
    }

    #[track_caller]
    fn wait(&mut self, what: &str, done: impl Fn(&mut Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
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

    #[track_caller]
    fn wait_titles(&mut self, expected: &[&str]) {
        self.wait(&format!("{expected:?}"), |rig| rig.titles() == expected);
    }

    fn view<R>(&mut self, read: impl FnOnce(&LauncherSection) -> R) -> R {
        self.rig.window.read(|cx| read(self.rig.view.read(cx)))
    }

    fn file_state(&mut self) -> FileState {
        self.view(|view| view.file_state)
    }

    fn titles(&mut self) -> Vec<String> {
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
        self.wait("the files", |rig| rig.titles().len() == ALL.len());
        self.rig.advance(OPEN_GUARD);
    }

    /// Clicks the row of the file `name`.
    fn click_file(&mut self, name: &str) {
        let id = self.view(|view| {
            let tile = view.tiles.iter().find(|tile| tile.title == name);
            format!("launcher-Files-{}", tile.expect("listed").key)
        });
        let bounds = self.rig.window.debug_bounds(id.leak()).expect("drawn");
        self.rig
            .click(bounds.center().x.into(), bounds.center().y.into());
    }

    /// The files the system was asked to look at, open or show (`kind`) so far.
    fn called(&self, kind: FileCall) -> Vec<String> {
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
    fn is_opening(&mut self) -> bool {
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
        Row::File(1),
        Row::File(2),
    ];
    assert_eq!(rows[..4], expected);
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
    assert_eq!(rig.rig.line(), Some(StateLine::NoFolders));
    rig.set(true, &[&docs]);
    rig.wait_titles(&REPORTS);
    assert_eq!(rig.rig.line(), None);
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
    assert_eq!(rig.rig.line(), None);
}

#[gpui::test]
fn a_new_index_changes_nothing_until_the_user_types(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-files-index", &FEW_APPS, true, false, cx);
    rig.rig.click_chip(Filter::Files);
    rig.rig.window.simulate_input("repor");
    rig.wait_titles(&REPORTS);
    let newest = rig.view(|view| view.answer.newest);
    std::fs::write(rig.dir.join("docs/Report zero.txt"), "").unwrap();
    rig.files.refresh_now();
    rig.wait("the folder is read again", |rig| {
        let read = &rig.files.folders()[0];
        read.state == FolderState::Ready && read.entries == 3
    });
    assert_eq!(rig.titles(), REPORTS);
    assert_eq!(rig.view(|view| view.answer.newest), newest, "not asked");
    rig.rig.window.simulate_input("t");
    rig.wait("the new file", |rig| rig.titles().len() == 3);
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
