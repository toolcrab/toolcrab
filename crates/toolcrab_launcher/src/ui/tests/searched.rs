//! The text that says where files were searched when none was found.

use std::path::{Path, PathBuf};

use super::files::FileRig;
use super::*;
use crate::service::files::roots::FolderState;

pub(super) const SEARCHED: &str = "launcher-searched";
const LINE: &str = "launcher-state";
const APPS: [(&str, &str); 1] = [("other", "Zed")];
/// Too long together for one line of the popover or of the list beside the pane.
const LONG: [&str; 2] = ["Invoices of the year", "Letters to the bank"];

impl FileRig {
    /// The text as it is drawn.
    fn searched(&mut self) -> Option<String> {
        self.bounds(SEARCHED)?;
        let view = self.rig.view.clone();
        self.rig.window.read(|cx| view.read(cx).searched_text(cx))
    }

    /// [`Self::wait_searched_under`] the line of the filter.
    #[track_caller]
    fn wait_searched(&mut self, text: &str) -> usize {
        let filter = self.rig.filter();
        self.wait_searched_under(filter, text)
    }

    /// Waits for `text` and checks that it stands right under the line that nothing of `filter` was
    /// found, and that the section ends with it; gives its lines.
    #[track_caller]
    pub(super) fn wait_searched_under(&mut self, filter: Filter, text: &str) -> usize {
        self.wait(text, |rig| rig.searched().as_deref() == Some(text));
        self.redraw();
        let no_match = Some(StateLine::NoMatch(filter));
        assert_eq!(self.rig.line(), no_match, "{text}");
        let line = self.bounds(LINE).expect("drawn");
        assert_eq!(line.size.height, px(tokens::EMPTY_STATE_HEIGHT), "{text}");
        let drawn = self.bounds(SEARCHED).expect("drawn");
        assert_eq!(drawn.top(), line.bottom(), "{text}");
        let height = self.view(|view| view.height());
        assert_eq!(drawn.bottom(), px(height), "{text}");
        self.view(|view| view.searched_lines)
    }

    /// Waits for `line` and checks that no text stands under it.
    #[track_caller]
    fn assert_only(&mut self, line: Option<StateLine>, at: &str) {
        self.wait(at, |rig| rig.rig.line() == line);
        self.settle();
        assert_eq!(self.rig.line(), line, "{at}");
        assert_eq!(self.bounds(SEARCHED), None, "{at}");
    }

    /// Chooses `docs` and the new folders `names`.
    fn choose_too(&mut self, names: &[&str]) {
        let mut folders = vec![self.dir.join("docs")];
        for name in names {
            folders.push(self.dir.join(name));
            std::fs::create_dir_all(self.dir.join(name)).unwrap();
        }
        let folders: Vec<&Path> = folders.iter().map(|folder| folder.as_path()).collect();
        self.set(true, &folders);
        self.wait("the folders are read", |rig| {
            rig.rig.window.read(|cx| {
                let states = rig.rig.model.read(cx).folders();
                states.len() == folders.len()
                    && states
                        .iter()
                        .all(|status| status.state == FolderState::Ready)
            })
        });
    }
}

#[gpui::test]
fn a_text_without_a_file_names_the_searched_folders_under_its_line(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-searched", &APPS, true, false, cx);
    rig.rig.click_chip(Filter::Files);
    rig.rig.window.simulate_input("qqq");
    rig.wait_searched("Searched in: docs");
    rig.rig.click_chip(Filter::All);
    rig.wait_searched("Files searched in: docs");

    rig.type_anew("pdf walrus", None);
    rig.wait_searched("Files searched in: docs");
    let expected = [
        Row::Heading(Group::Files),
        Row::Understood,
        Row::State(StateLine::NoMatch(Filter::All)),
        Row::Searched { lines: 1 },
    ];
    assert_eq!(rig.file_rows(), expected);
}

#[gpui::test]
fn it_names_a_folder_that_was_stopped_or_is_not_connected_as_not_searched(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-searched-not", &APPS, true, false, cx);
    rig.rig.click_chip(Filter::Files);
    rig.rig.window.simulate_input("qqq");
    rig.wait_searched("Searched in: docs");
    rig.add_stuck_folder();
    rig.assert_only(Some(StateLine::ReadingFolders), "a first reading");
    let [docs, late, gone] = ["docs", "late", "gone"].map(|name| rig.dir.join(name));
    rig.files.stop_reading(&late);
    rig.wait_searched("Searched in: docs · Not searched: late");
    rig.set(true, &[&docs, &late, &gone]);
    rig.wait_searched("Searched in: docs · Not searched: late, gone");
    rig.set(true, &[&gone]);
    rig.wait_searched("Not searched: gone");
}

#[gpui::test]
fn it_stays_while_a_refresh_reads_the_folders_again(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-searched-again", &APPS, true, false, cx);
    let [docs, more] = ["docs", "more"].map(|name| rig.dir.join(name));
    std::fs::create_dir_all(&more).unwrap();
    std::fs::write(more.join("Letter.txt"), "").unwrap();
    rig.set(true, &[&docs, &more]);
    rig.rig.click_chip(Filter::Files);
    rig.rig.window.simulate_input("qqq");
    rig.wait_searched("Searched in: docs, more");

    rig.disk
        .set(|world| world.stuck_walks = vec!["docs", "more"]);
    rig.refresh_folders();
    let states = |rig: &mut FileRig| {
        let folders = rig
            .rig
            .window
            .read(|cx| rig.rig.model.read(cx).folders().to_vec());
        folders
            .into_iter()
            .map(|status| status.state)
            .collect::<Vec<_>>()
    };
    rig.wait("the first folder is read", |rig| {
        states(rig) == [FolderState::Reading, FolderState::Waiting]
    });
    rig.wait_searched("Searched in: docs, more");
    rig.disk.set(|world| world.stuck_walks = vec!["more"]);
    rig.wait("the second folder is read", |rig| {
        states(rig) == [FolderState::Ready, FolderState::Reading]
    });
    rig.wait_searched("Searched in: docs, more");
}

/// `docs` and the empty folder `more`, both read, with a text that no file matches under Files.
fn open_with_empty_folder(name: &str, cx: &mut TestAppContext) -> (FileRig, [PathBuf; 2]) {
    let mut rig = FileRig::open(name, &APPS, true, false, cx);
    let folders = ["docs", "more"].map(|name| rig.dir.join(name));
    rig.choose_too(&["more"]);
    rig.rig.click_chip(Filter::Files);
    rig.rig.window.simulate_input("qqq");
    rig.wait_searched("Searched in: docs, more");
    (rig, folders)
}

#[gpui::test]
fn it_stays_while_a_refresh_reads_an_empty_folder_again(cx: &mut TestAppContext) {
    let (mut rig, _) = open_with_empty_folder("launcher-searched-empty", cx);
    rig.disk
        .set(|world| world.stuck_walks = vec!["docs", "more"]);
    rig.refresh_folders();
    for standing in ["docs", "more"] {
        rig.wait("the walk stands still", |rig| {
            rig.disk.get(|world| world.standing == [standing])
        });
        rig.settle();
        assert_eq!(rig.searched().as_deref(), Some("Searched in: docs, more"));
        assert_eq!(rig.rig.line(), Some(StateLine::NoMatch(Filter::Files)));
        rig.disk.set(|world| world.stuck_walks = vec!["more"]);
    }
}

#[gpui::test]
fn an_empty_folder_that_went_and_came_back_is_read_for_the_first_time(cx: &mut TestAppContext) {
    let (mut rig, [docs, more]) = open_with_empty_folder("launcher-searched-anew", cx);
    let reading = Some(StateLine::ReadingFolders);
    rig.disk.set(|world| world.stuck_walks = vec!["more"]);
    rig.set(true, &[&docs]);
    rig.wait_searched("Searched in: docs");
    rig.set(true, &[&docs, &more]);
    rig.assert_only(reading, "added again");
    rig.disk.set(|world| world.stuck_walks.clear());
    rig.wait_searched("Searched in: docs, more");

    // The model sees no state from between.
    rig.disk.set(|world| world.stuck_walks = vec!["more"]);
    rig.files.set_folders(true, vec![docs.clone()]);
    rig.files.set_folders(true, vec![docs, more]);
    rig.assert_only(reading, "added again at once");
}

#[gpui::test]
fn it_shows_only_where_a_search_for_files_found_nothing(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-searched-none", &APPS, true, false, cx);
    let no_match = |filter| Some(StateLine::NoMatch(filter));
    // Long after the date of the files: none of them is offered while the text is blank.
    rig.set_days(60);
    rig.redraw();
    rig.assert_only(None, "a blank field under All");
    rig.rig.click_chip(Filter::Files);
    rig.assert_only(Some(StateLine::TypeForFiles), "a blank field under Files");
    rig.rig.window.simulate_input("-");
    rig.assert_only(Some(StateLine::TypeForFiles), "no letter under Files");
    rig.rig.keys("backspace");
    rig.rig.click_chip(Filter::All);
    rig.rig.window.simulate_input("q");
    rig.assert_only(no_match(Filter::All), "one letter under All");
    rig.rig.window.simulate_input("qq");
    rig.wait_searched("Files searched in: docs");
    for filter in [Filter::Apps, Filter::Actions] {
        rig.rig.click_chip(filter);
        rig.assert_only(no_match(filter), "a filter without files");
    }
    rig.rig.click_chip(Filter::All);
    rig.type_anew("zed", None);
    rig.assert_only(None, "an app is listed");
    assert_eq!(rig.titles(), ["Zed"]);

    rig.type_anew("qqq", None);
    rig.wait_searched("Files searched in: docs");
    let docs = rig.dir.join("docs");
    rig.set(false, &[&docs]);
    assert_eq!(rig.file_state(), FileState::Off);
    rig.assert_only(no_match(Filter::All), "off");
    rig.set(true, &[]);
    assert_eq!(rig.file_state(), FileState::NoFolders);
    rig.assert_only(no_match(Filter::All), "no folder");
    let window = &mut rig.rig.window;
    window.update(|_, cx| cx.set_global(TestSettings(Settings::default())));
    rig.apply();
    assert_eq!(rig.file_state(), FileState::NotSetUp);
    rig.assert_only(no_match(Filter::All), "not set up");
}

#[gpui::test]
fn the_section_is_as_high_as_its_rows_with_the_text(cx: &mut TestAppContext) {
    let names = format!("docs, {}, {}", LONG[0], LONG[1]);
    for (shown, width) in [(Presentation::Window, 308.0), (Presentation::Centre, 616.0)] {
        let name = format!("launcher-searched-height-{width}");
        let mut rig = FileRig::open_as(&name, &APPS, true, false, shown, cx);
        rig.rig.window.simulate_resize(size(px(width), px(900.0)));
        let (model, layout) = (rig.rig.model.clone(), Layout::of(shown));
        let blank = |rig: &mut FileRig| {
            rig.redraw();
            let drawn = rig.view(|view| view.height());
            let window = &mut rig.rig.window;
            let first = window.read(|cx| model.read(cx).first_height(layout, width, cx));
            assert_eq!(first, drawn, "a blank field at {width}");
            first
        };
        let before = blank(&mut rig);
        rig.choose_too(&LONG);
        assert_eq!(blank(&mut rig), before, "with more folders at {width}");

        rig.rig.window.simulate_input("qqq");
        let of_all = rig.wait_searched(&format!("Files searched in: {names}"));
        assert_eq!(of_all > 1, shown == Presentation::Window, "All at {width}");
        rig.rig.click_chip(Filter::Files);
        let of_files = rig.wait_searched(&format!("Searched in: {names}"));
        assert!(of_files > 1, "Files at {width}: {of_files}");
    }
}
