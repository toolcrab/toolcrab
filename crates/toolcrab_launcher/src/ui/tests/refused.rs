//! The notice about folders the system does not let Toolcrab read: when it shows, how it fits,
//! and what a return from the system's settings does.

use std::path::PathBuf;

use serde_json::Value;
use toolcrab_ui::{i18n, line_width};

use super::card::{self, has_card, offer, stored, with_reports};
use super::files::FileRig;
use super::*;
use crate::service::files::roots::FolderState;
use crate::service::files::service::tests::slow_files;
use crate::service::launcher::tests::{FileCall, wait_for};

const NOTICE: &str = "launcher-refused";
const TEXT: &str = "launcher-refused-text";
pub(super) const OPEN: &str = "launcher-refused-open";
const SKIP: &str = "launcher-refused-skip";

impl FileRig {
    /// The system refuses the folders with these names from now on.
    fn set_refused(&mut self, names: &[&'static str]) {
        let refused = names
            .iter()
            .map(|name| (*name, FolderState::PrivacyRefused));
        let refused = refused.collect();
        self.disk.set(|world| world.unusable = refused);
    }

    /// Chooses the folders `names` too, paths from the directory of the test, before `docs`; the
    /// system refuses these.
    pub(super) fn refuse(&mut self, names: &[&'static str]) {
        let own_names = names.iter().map(|name| name.rsplit('/').next().unwrap());
        self.set_refused(&own_names.collect::<Vec<_>>());
        let mut folders: Vec<_> = names.iter().map(|name| self.dir.join(name)).collect();
        for folder in &folders {
            std::fs::create_dir_all(folder).unwrap();
        }
        folders.push(self.dir.join("docs"));
        let folders: Vec<&Path> = folders.iter().map(|folder| folder.as_path()).collect();
        self.set(true, &folders);
        let count = names.len();
        self.wait("the refusal", |rig| rig.refused() == count);
    }

    /// Chooses the folder `home` too, before `docs`; the system refuses `Desktop` in it.
    fn refuse_inside(&mut self) {
        let home = self.dir.join("home");
        let desktop = home.join("Desktop");
        std::fs::create_dir_all(&desktop).unwrap();
        self.disk.set(|world| {
            world.guarded = vec![desktop.clone()];
            world.refused = vec![desktop];
        });
        let docs = self.dir.join("docs");
        self.set(true, &[&home, &docs]);
        self.wait("the refusal below", |rig| rig.refused() == 1);
    }

    /// Chooses the user's own folders by an opening, as at the first one; the system refuses
    /// `names` of them. Lists the files of the others, if any, with no tile held.
    fn choose_own(name: &str, names: &[&'static str], cx: &mut TestAppContext) -> (Self, PathBuf) {
        let (mut rig, dir) = with_reports(name, cx);
        rig.set_refused(names);
        rig.rig.reopen();
        assert_eq!(rig.stored_folders(), (1, paths(&dir, &card::NAMES)));
        rig.apply();
        let count = names.len();
        rig.wait("the refusal", |rig| rig.refused() == count);
        rig.rig.click_chip(Filter::Files);
        rig.rig.window.simulate_input("report");
        let read = card::NAMES.len() - count;
        rig.wait("the files", |rig| rig.titles().len() == read);
        rig.rig.advance(OPEN_GUARD);
        assert!(!rig.holds_every());
        (rig, dir)
    }

    /// How often the list of folders was stored, and the last one.
    fn stored_folders(&mut self) -> (usize, Value) {
        let mut stored = stored(&mut self.rig);
        stored.retain(|(name, _)| name == "launcher.folders");
        (stored.len(), stored.pop().expect("stored").1)
    }

    #[track_caller]
    pub(super) fn click_on(&mut self, id: &'static str) {
        let center = self.bounds(id).expect(id).center();
        self.rig.click(center.x.into(), center.y.into());
    }

    /// Presses Tab until the second button has the keyboard, right after the first one.
    #[track_caller]
    fn tab_to_skip(&mut self) {
        let mut before = false;
        for _ in 0..30 {
            self.rig.keys("tab");
            let [open, skip] = self.view(|view| view.refused_focus.clone());
            let window = &mut self.rig.window;
            let now = window.update(|window, _| [&open, &skip].map(|at| at.is_focused(window)));
            if now[1] {
                assert!(before, "the first button comes before it");
                return;
            }
            before = now[0];
        }
        panic!("Tab does not reach the button");
    }

    /// The height of a section whose view does not exist yet, and a new view, count the notice as
    /// this drawn one does. For a blank field under All.
    #[track_caller]
    fn assert_first_height_counts(&mut self, shown: Presentation, width: f32) {
        let model = self.rig.model.clone();
        let layout = Layout::of(shown);
        let height = self.rig.height();
        let window = &mut self.rig.window;
        let first = window.read(|cx| model.read(cx).first_height(layout, width, cx));
        assert_eq!(first, height, "{shown:?}: before the view exists");
        let undrawn = window.update(|window, cx| {
            let close: CloseSection = Rc::new(|_, _| {});
            let new = cx.new(|cx| LauncherSection::new(model, close, shown, window, cx));
            new.read(cx).refused_content
        });
        assert!(undrawn.lines > 0, "{shown:?}: before the view is drawn");
        let drawn = self.view(|view| view.refused_content);
        assert_eq!(undrawn.has_skip, drawn.has_skip, "{shown:?}");
    }

    /// How many folders the model knows as refused.
    pub(super) fn refused(&mut self) -> usize {
        let model = self.rig.model.clone();
        self.rig.window.read(|cx| model.read(cx).refused.len())
    }

    pub(super) fn notice(&mut self) -> Option<String> {
        let view = self.rig.view.clone();
        self.rig.window.read(|cx| view.read(cx).refused_text(cx))
    }

    /// Another window comes to the front, then this one again.
    fn leave_and_return(&mut self) {
        self.rig.window.deactivate_window();
        self.rig.window.run_until_parked();
        self.rig.window.update(|window, _| window.activate_window());
        self.rig.window.run_until_parked();
    }

    fn looks(&self) -> usize {
        self.disk.get(|world| world.looks)
    }

    /// Does `change` while another section of the surface is shown.
    fn surface_away(&mut self, change: impl FnOnce(&mut Self)) {
        let surface = self.rig.surface.clone();
        let show = |rig: &mut Self, shown| {
            surface.update(&mut rig.rig.window, |surface, cx| {
                surface.shown = shown;
                cx.notify();
            });
            rig.rig.window.run_until_parked();
        };
        show(self, false);
        change(self);
        show(self, true);
    }

    fn refresh_refused(&mut self) {
        let model = self.rig.model.clone();
        self.rig
            .window
            .read(|cx| model.read(cx).refresh_refused_folders());
    }

    /// The rows stand under `notice`, and the section's height ends with them.
    #[track_caller]
    fn assert_height_counts(&mut self, notice: Bounds<Pixels>) {
        let (height, rows) = self.view(|view| {
            let rows = logic::rows_height(view.rows.keys(), view.layout);
            (view.height(), rows)
        });
        assert_eq!(notice.bottom() + px(tokens::GAP + rows), px(height));
    }

    fn lines(&mut self) -> usize {
        self.view(|view| view.refused_content.lines)
    }

    /// Lists `REPORTS` under Files; no tile is held.
    fn list_two(&mut self) {
        self.rig.click_chip(Filter::Files);
        self.rig.window.simulate_input("report");
        self.wait("the files", |rig| rig.titles().len() == 2);
        self.rig.advance(OPEN_GUARD);
        assert!(!self.holds_every());
    }

    /// Whether a click on any tile would do nothing now.
    fn holds_every(&mut self) -> bool {
        let now = self.rig.window.executor().now();
        self.view(|view| view.guard.holds("any", now))
    }

    /// Clicks the first file at once, which opens nothing, and again after the time of the hold.
    #[track_caller]
    fn assert_held_for_a_moment(&mut self) {
        let first = self.titles()[0].clone();
        self.click_file(&first);
        assert!(!self.is_opening(), "held");
        assert!(self.called(FileCall::Look).is_empty(), "held");
        self.rig.advance(OPEN_GUARD);
        self.click_file(&first);
        self.wait("the file opens", |rig| {
            rig.called(FileCall::Open) == [first.as_str()]
        });
    }
}

/// As the setting holds the folders `names` of `dir`.
fn paths(dir: &Path, names: &[&str]) -> Value {
    json!(names.iter().map(|name| dir.join(name)).collect::<Vec<_>>())
}

#[gpui::test]
fn it_shows_under_all_and_files_and_goes_when_the_user_comes_back_with_the_access(
    cx: &mut TestAppContext,
) {
    let mut rig = FileRig::open("launcher-refused", &[("a", "Mail")], true, false, cx);
    rig.rig.click_chip(Filter::Files);
    assert_eq!((rig.notice(), rig.bounds(NOTICE)), (None, None));
    rig.settle_disk();
    let looks = rig.looks();
    rig.leave_and_return();
    rig.settle_disk();
    assert_eq!(rig.looks(), looks, "nothing is refused, so nothing is read");

    rig.refuse(&["Desktop", "Documents"]);
    for filter in [Filter::Apps, Filter::Actions] {
        rig.rig.click_chip(filter);
        assert_eq!(
            (rig.notice(), rig.bounds(NOTICE)),
            (None, None),
            "{filter:?}"
        );
    }
    for filter in [Filter::All, Filter::Files] {
        rig.rig.click_chip(filter);
        let text = rig.notice().expect("shown");
        assert!(text.contains(": Desktop, Documents. "), "{text}");
        assert!(rig.bounds(NOTICE).is_some(), "{filter:?}");
    }

    std::fs::write(rig.dir.join("Desktop").join("Budget.txt"), "").unwrap();
    rig.rig.window.simulate_input("budget");
    rig.wait("no file yet", |rig| {
        rig.rig.line() == Some(StateLine::NoMatch(Filter::Files))
    });
    rig.leave_and_return();
    rig.settle_disk();
    assert!(rig.bounds(NOTICE).is_some(), "still refused");

    rig.disk.set(|world| world.unusable.clear());
    rig.leave_and_return();
    rig.wait_titles(&["Budget.txt"]);
    rig.wait("both folders are read", |rig| rig.notice().is_none());
    assert_eq!(rig.bounds(NOTICE), None);
}

#[gpui::test]
fn an_opening_reads_a_refused_folder_again(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-refused-open", &[("a", "Mail")], true, false, cx);
    rig.refuse(&["Desktop"]);
    rig.disk.set(|world| world.unusable.clear());
    rig.rig.reopen();
    rig.wait("the folder is read", |rig| rig.refused() == 0);
}

#[gpui::test]
fn an_opening_reads_a_folder_again_that_was_in_the_cloud(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-cloud-open", &[], true, false, cx);
    let state = |rig: &FileRig| rig.files.folders()[0].state.clone();
    let cloud = vec![("Old", FolderState::NotDownloaded)];
    rig.disk.set(|world| world.unusable = cloud);
    let old = rig.dir.join("Old");
    std::fs::create_dir_all(&old).unwrap();
    rig.set(true, &[&old]);
    rig.wait("it is in the cloud", |rig| {
        state(rig) == FolderState::NotDownloaded
    });
    rig.disk.set(|world| world.unusable.clear());
    rig.settle_disk();
    assert_eq!(state(&rig), FolderState::NotDownloaded);
    rig.rig.reopen();
    rig.wait("the folder is read", |rig| state(rig) == FolderState::Ready);
}

#[gpui::test]
fn a_folder_inside_a_guarded_one_goes_by_the_name_of_that_one(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-refused-named", &[], true, false, cx);
    let documents = rig.dir.join("home/Documents");
    rig.disk.set(|world| world.guarded = vec![documents]);
    rig.refuse(&["home/Documents/Work"]);
    let text = rig.notice().expect("shown");
    assert!(text.contains(": Documents. "), "{text}");
    rig.refuse(&["home/Documents/Work", "disk", "home/Documents/Plans/2026"]);
    let text = rig.notice().expect("shown");
    assert!(text.contains(": Documents, disk. "), "{text}");
}

#[gpui::test]
fn the_shell_gets_the_names_of_the_notice_while_a_folder_is_refused(cx: &mut TestAppContext) {
    use crate::ui::contract::{LauncherUi, open_folder_access, refused_folder_names};
    let mut rig = FileRig::open("launcher-refused-shell", &[], true, false, cx);
    let names = |rig: &mut FileRig| rig.rig.window.read(refused_folder_names);
    let documents = rig.dir.join("home/Documents");
    rig.disk.set(|world| world.guarded = vec![documents]);
    rig.refuse(&["Desktop"]);
    assert_eq!(names(&mut rig), None, "no model");
    let opened = |rig: &FileRig| rig.rig.system.get(|world| world.folder_access_opened);
    rig.rig.window.read(open_folder_access);

    let model = rig.rig.model.clone();
    (rig.rig.window).update(|_, cx| cx.set_global(LauncherUi(model)));
    for (refused, expected) in [
        (vec!["Desktop"], "Desktop"),
        (vec!["home/Documents/Work"], "Documents"),
        (
            vec!["home/Documents/Work", "disk", "home/Documents/Plans"],
            "Documents, disk",
        ),
    ] {
        rig.refuse(&refused);
        assert_eq!(names(&mut rig).as_deref(), Some(expected));
        let notice = rig.notice().expect("shown");
        assert!(notice.contains(&format!(": {expected}. ")), "{notice}");
    }
    rig.rig.window.read(open_folder_access);
    wait_for("the pane", || opened(&rig) == 1);

    let docs = rig.dir.join("docs");
    let work = rig.dir.join("home/Documents/Work");
    rig.set(false, &[&work, &docs]);
    rig.wait("the search is off", |rig| rig.refused() == 0);
    assert_eq!(names(&mut rig), None, "off");
    rig.set(true, &[&work, &docs]);
    rig.wait("the refusal", |rig| rig.refused() == 1);
    assert_eq!(names(&mut rig).as_deref(), Some("Documents"));
    rig.set(true, &[&docs]);
    rig.wait("none is refused", |rig| rig.refused() == 0);
    assert_eq!(names(&mut rig), None, "none is refused");
}

#[gpui::test]
fn the_second_button_takes_the_refused_folders_out_of_the_setting(cx: &mut TestAppContext) {
    let names = ["Desktop", "Documents"];
    for by_keyboard in [false, true] {
        let name = format!("launcher-refused-skip-{by_keyboard}");
        let (mut rig, dir) = FileRig::choose_own(&name, &names, cx);
        match by_keyboard {
            true => {
                rig.tab_to_skip();
                rig.rig.keys("enter");
            }
            false => rig.click_on(SKIP),
        }
        assert_eq!(rig.stored_folders(), (2, paths(&dir, &["Downloads"])));
        rig.apply();
        rig.wait("the notice goes", |rig| rig.lines() == 0);
        assert!(rig.holds_every());
        rig.redraw();
        assert_eq!((rig.notice(), rig.bounds(NOTICE)), (None, None));
        assert!(rig.rig.field_focused());
        assert_eq!(rig.titles(), ["Report Downloads.txt"]);
        assert_eq!(rig.rig.system.get(|world| world.folder_access_opened), 0);
    }
}

#[gpui::test]
fn both_buttons_take_the_first_click_of_a_row(cx: &mut TestAppContext) {
    let (mut rig, dir) = FileRig::choose_own("launcher-refused-row", &["Desktop"], cx);
    let opened = |rig: &FileRig| rig.rig.system.get(|world| world.folder_access_opened);
    let [open, skip] = [OPEN, SKIP].map(|id| rig.bounds(id).expect(id).center());
    let click = |rig: &mut FileRig, at: Point<Pixels>, click_count| {
        rig.rig.click_number(click_count, at.x.into(), at.y.into());
    };
    for click_count in [2, 3, 1, 2, 3] {
        click(&mut rig, open, click_count);
    }
    wait_for("the first click", || opened(&rig) > 0);
    for click_count in [2, 3] {
        click(&mut rig, skip, click_count);
        assert_eq!(rig.stored_folders().0, 1, "{click_count}");
    }
    let left = (2, paths(&dir, &["Documents", "Downloads"]));
    for click_count in [1, 2] {
        click(&mut rig, skip, click_count);
        assert_eq!(rig.stored_folders(), left, "{click_count}");
    }
    assert_eq!(opened(&rig), 1);
}

#[gpui::test]
fn a_list_that_the_second_button_empties_is_not_filled_again(cx: &mut TestAppContext) {
    let (mut rig, dir) = FileRig::choose_own("launcher-refused-skip-all", &card::NAMES, cx);
    rig.click_on(SKIP);
    assert_eq!(rig.stored_folders(), (2, json!([])));
    rig.apply();
    rig.wait("no folder", |rig| rig.file_state() == FileState::NoFolders);
    rig.wait("the notice goes", |rig| rig.lines() == 0);
    assert!(
        has_card(&mut rig.rig),
        "the folders are offered under Files"
    );

    let count = stored(&mut rig.rig).len();
    for _ in 0..2 {
        rig.rig.reopen();
        rig.apply();
        assert_eq!(rig.file_state(), FileState::NoFolders);
    }
    assert_eq!(stored(&mut rig.rig).len(), count, "nothing is stored");
    let model = rig.rig.model.clone();
    let offered = (rig.rig.window).read(|cx| model.read(cx).offered.clone());
    assert_eq!(json!(offered), paths(&dir, &card::NAMES));
}

#[gpui::test]
fn the_second_button_takes_every_spelling_of_a_refused_folder(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-refused-skip-slash", &[], true, false, cx);
    offer(&mut rig.rig, None);
    rig.refuse(&["Desktop"]);
    let (desktop, docs) = (rig.dir.join("Desktop"), rig.dir.join("docs"));
    let slash = PathBuf::from(format!("{}/", desktop.display()));
    rig.set(true, &[&desktop, &docs, &slash]);
    rig.click_on(SKIP);
    assert_eq!(rig.stored_folders(), (1, json!([docs])));
}

#[gpui::test]
fn only_a_refused_folder_that_is_chosen_itself_brings_the_second_button(cx: &mut TestAppContext) {
    for (shown, width) in [
        (Presentation::Popover, 308.0),
        (Presentation::Centre, 616.0),
    ] {
        let name = format!("launcher-refused-skip-below-{shown:?}");
        let mut rig = FileRig::open_as(&name, &[("a", "Mail")], true, false, shown, cx);
        offer(&mut rig.rig, None);
        rig.rig.window.simulate_resize(size(px(width), px(800.0)));
        rig.refuse_inside();
        rig.redraw();
        assert!(rig.bounds(OPEN).is_some() && rig.bounds(SKIP).is_none());
        let one = rig.bounds(NOTICE).expect("shown");
        rig.assert_height_counts(one);
        rig.assert_first_height_counts(shown, width);
        let lines = rig.lines();

        let (home, docs) = (rig.dir.join("home"), rig.dir.join("docs"));
        rig.set_refused(&["Desktop"]);
        rig.rig.advance(OPEN_GUARD);
        rig.set(true, &[&home.join("Desktop"), &docs]);
        rig.wait("the second button", |rig| rig.bounds(SKIP).is_some());
        assert!(rig.holds_every(), "the rows moved by themselves");
        rig.redraw();
        assert_eq!(rig.lines(), lines);
        let two = rig.bounds(NOTICE).expect("shown");
        assert_eq!(two.size.height - one.size.height, px(28.0 + tokens::GAP));
        rig.assert_height_counts(two);
        rig.assert_first_height_counts(shown, width);

        rig.refuse(&["Pictures"]);
        rig.set(true, &[&home, &docs, &rig.dir.join("Pictures")]);
        rig.wait("both", |rig| {
            rig.notice()
                .is_some_and(|text| text.contains(": Desktop, Pictures. "))
        });
        rig.redraw();
        rig.tab_to_skip();
        rig.rig.keys("enter");
        assert_eq!(rig.stored_folders(), (1, json!([home, docs])));
        rig.apply();
        rig.wait("the second button goes", |rig| rig.bounds(SKIP).is_none());
        assert!(rig.bounds(OPEN).is_some());
        assert!(rig.rig.field_focused());
        let left = rig.bounds(NOTICE).expect("shown");
        rig.assert_height_counts(left);
    }
}

#[gpui::test]
fn it_names_a_folder_below_a_chosen_one_until_the_user_comes_back_with_the_access(
    cx: &mut TestAppContext,
) {
    let mut rig = FileRig::open("launcher-refused-below", &[], true, false, cx);
    rig.refuse_inside();
    rig.rig.click_chip(Filter::Files);
    assert_eq!(rig.file_state(), FileState::Ready);
    let text = rig.notice().expect("shown");
    assert!(text.contains(": Desktop. "), "{text}");
    assert!(rig.bounds(NOTICE).is_some() && rig.bounds(OPEN).is_some());

    rig.disk.set(|world| world.refused.clear());
    rig.leave_and_return();
    rig.wait("the notice goes", |rig| rig.bounds(NOTICE).is_none());
    assert_eq!(rig.notice(), None);
}

#[gpui::test]
fn a_return_reads_nothing_while_the_folder_below_is_still_refused(cx: &mut TestAppContext) {
    let name = "launcher-refused-below-still";
    let mut rig = FileRig::open_on(slow_files, name, &[], true, false, Presentation::Window, cx);
    rig.refuse_inside();
    rig.rig.click_chip(Filter::Files);
    rig.settle_disk();
    let walks = |rig: &FileRig| rig.disk.get(|world| world.walks.len());
    let before = (rig.looks(), walks(&rig));
    rig.leave_and_return();
    rig.settle_disk();
    assert!(rig.looks() > before.0, "the system is asked");
    assert_eq!(walks(&rig), before.1);
    assert!(rig.bounds(NOTICE).is_some());

    rig.disk.set(|world| world.refused.clear());
    rig.leave_and_return();
    rig.wait("the notice goes", |rig| rig.bounds(NOTICE).is_none());
    assert_eq!(walks(&rig), before.1 + 1, "only the folder above is read");
}

#[gpui::test]
fn a_return_during_the_first_reading_reads_a_folder_with_a_new_access_again(
    cx: &mut TestAppContext,
) {
    let name = "launcher-refused-below-first";
    let mut rig = FileRig::open_on(slow_files, name, &[], true, false, Presentation::Window, cx);
    let home = rig.dir.join("home");
    let desktop = home.join("Desktop");
    std::fs::create_dir_all(&desktop).unwrap();
    rig.disk.set(|world| {
        world.guarded = vec![desktop.clone()];
        world.refused = vec![desktop];
        world.stuck_walks = vec!["home"];
    });
    let docs = rig.dir.join("docs");
    rig.set(true, &[&home, &docs]);
    rig.wait("the first reading", |rig| {
        let model = rig.rig.model.clone();
        let is_first = (rig.rig.window).read(|cx| model.read(cx).is_first_reading(&home));
        is_first && rig.disk.get(|world| world.standing == ["home"])
    });
    let reads = rig.disk.get(|world| world.clock_reads);
    rig.disk.set(|world| {
        world.stuck_clock = true;
        world.stuck_walks.clear();
    });
    let disk = rig.disk.clone();
    wait_for("the walk ends", || {
        disk.get(|world| world.clock_reads > reads)
    });
    rig.disk.set(|world| world.refused.clear());
    rig.leave_and_return();
    rig.disk.set(|world| world.stuck_clock = false);

    rig.settle_disk();
    rig.wait("the end is seen", |rig| {
        let model = rig.rig.model.clone();
        let folders = rig.files.folders();
        (rig.rig.window).read(|cx| model.read(cx).folders() == folders)
    });
    let status = rig.files.folders().swap_remove(0);
    assert_eq!((status.state, status.refused), (FolderState::Ready, vec![]));
    assert_eq!((rig.refused(), rig.notice()), (0, None));
    let walks = rig.disk.get(|world| world.walks.clone());
    assert_eq!(walks.iter().filter(|name| *name == "home").count(), 2);
}

#[gpui::test]
fn the_button_opens_the_settings_by_a_click_and_by_the_keyboard(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-refused-keys", &[("a", "Mail")], true, false, cx);
    rig.refuse(&["Desktop"]);
    rig.rig.click_chip(Filter::Files);
    let opened = |rig: &FileRig| rig.rig.system.get(|world| world.folder_access_opened);
    let button = rig.bounds(OPEN).expect("drawn").center();
    rig.rig.click(button.x.into(), button.y.into());
    wait_for("the click", || opened(&rig) == 1);
    assert!(rig.rig.field_focused());
    let to_button = "tab ".repeat(Filter::ALL.len() + 2);
    rig.rig.keys(&format!("{to_button}enter"));
    wait_for("Enter", || opened(&rig) == 2);
    assert!(rig.rig.launched().is_empty());
}

#[gpui::test]
fn it_fits_in_every_language_width_and_layout(cx: &mut TestAppContext) {
    const LONG: &str = "A folder with quite a long name of its own";
    for (shown, widths) in [
        (Presentation::Popover, [308.0, 356.0]),
        (Presentation::Centre, [616.0, 616.0]),
    ] {
        let name = format!("launcher-refused-{shown:?}");
        let mut rig = FileRig::open_as(&name, &[("a", "Mail")], true, false, shown, cx);
        rig.refuse(&["Desktop", "Documents", LONG, "Downloads"]);
        rig.rig.click_chip(Filter::Files);
        rig.rig.window.simulate_input("report");
        rig.wait("the files", |rig| rig.titles().len() == 2);
        for width in widths {
            for locale in i18n::available() {
                let why = format!("{shown:?} {width} {locale}");
                let window = &mut rig.rig.window;
                window.update(|_, cx| cx.set_global(ShownLocale(locale)));
                window.simulate_resize(size(px(width), px(800.0)));
                window.run_until_parked();
                rig.redraw();

                let text = rig.notice().expect(&why);
                assert!(!text.contains("launcher."), "{why}: {text}");
                if locale == "en" {
                    let expected = "macOS blocks access to: Desktop, Documents, A folder with \
                                    quite a long na… and 1 more. Press “Open System Settings”, \
                                    find Toolcrab in the list and allow it.";
                    assert_eq!(text, expected, "{why}");
                }
                let lines = rig.lines();
                assert!((1..=8).contains(&lines), "{why}: {lines} lines");
                let notice = rig.bounds(NOTICE).expect(&why);
                let (words, button) = (rig.bounds(TEXT).unwrap(), rig.bounds(OPEN).unwrap());
                assert_eq!(words.size.height, px(lines as f32 * 18.0), "{why}");
                assert!(rig.strip().bottom() < notice.top(), "{why}");
                assert!(words.top() > notice.top() && words.bottom() < button.top());
                let skip = rig.bounds(SKIP).expect(&why);
                assert!(button.bottom() < skip.top(), "{why}");
                assert!(skip.bottom() < notice.bottom(), "{why}");
                for button in [button, skip] {
                    assert!(button.left() > notice.left() && button.right() < notice.right());
                }
                // One line each: gpui-component leaves 10 points on both sides of a label.
                let room = f32::from(button.size.width) - 20.0;
                // `text_sm`, the size of the labels.
                let font = 0.875
                    * rig
                        .rig
                        .window
                        .update(|window, _| f32::from(window.rem_size()));
                for key in [
                    "settings.permissions.open_settings",
                    "launcher.section.files_refused_skip",
                ] {
                    let label = i18n::text_in(locale, key, &[]);
                    assert_ne!(label, key, "{why}");
                    let wide = match locale {
                        // The test font has no such characters: they are as wide as high.
                        "ja" => label.chars().count() as f32 * font,
                        _ => rig.rig.window.update(|window, _| {
                            let size = px(font);
                            line_width(&label, window.text_style().font(), size, window)
                        }),
                    };
                    assert!(wide <= room, "{why}: {label} is {wide} wide");
                }
                assert_eq!((notice.left(), notice.right()), (px(0.0), px(width)));

                rig.assert_height_counts(notice);
            }
        }
    }
}

#[gpui::test]
fn the_rows_are_held_when_the_notice_appears_by_itself(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-refused-comes", &[], true, false, cx);
    rig.list_two();
    rig.refuse(&["Desktop"]);
    assert!(rig.lines() > 0);
    rig.assert_held_for_a_moment();
}

#[gpui::test]
fn the_rows_are_held_when_the_notice_goes_by_itself(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-refused-goes", &[], true, false, cx);
    rig.refuse(&["Desktop"]);
    rig.list_two();
    assert!(rig.lines() > 0);
    rig.disk.set(|world| world.unusable.clear());
    rig.leave_and_return();
    rig.wait("the notice goes", |rig| rig.lines() == 0);
    rig.assert_held_for_a_moment();
}

#[gpui::test]
fn no_row_is_held_when_the_user_shows_hides_or_wraps_the_notice(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-refused-free", &[], true, false, cx);
    rig.refuse(&["Desktop", "Documents"]);
    rig.list_two();
    let narrow = rig.lines();
    let window = &mut rig.rig.window;
    window.simulate_resize(size(px(616.0), px(800.0)));
    window.run_until_parked();
    rig.redraw();
    assert!((1..narrow).contains(&rig.lines()));
    assert!(!rig.holds_every(), "a resize");
    let wide = rig.lines();
    rig.rig.click_chip(Filter::Apps);
    assert_eq!((rig.lines(), rig.holds_every()), (0, false), "it goes");
    for filter in [Filter::Files, Filter::All, Filter::Files] {
        rig.rig.click_chip(filter);
        assert_eq!(
            (rig.lines(), rig.holds_every()),
            (wide, false),
            "{filter:?}"
        );
    }
    rig.rig.click_chip(Filter::Apps);
    rig.rig.reopen();
    assert_eq!(
        (rig.lines(), rig.holds_every()),
        (wide, false),
        "an opening"
    );
    rig.rig.click_chip(Filter::Files);
    rig.surface_away(|rig| {
        rig.disk.set(|world| world.unusable.clear());
        rig.refresh_refused();
        rig.wait("the folders are read", |rig| rig.refused() == 0);
    });
    assert_eq!((rig.lines(), rig.holds_every()), (0, false), "a late look");
}

#[gpui::test]
fn under_all_it_stands_above_the_list_and_the_height_counts_it(cx: &mut TestAppContext) {
    for (shown, width) in [
        (Presentation::Popover, 308.0),
        (Presentation::Centre, 616.0),
    ] {
        let name = format!("launcher-refused-all-{shown:?}");
        let mut rig = FileRig::open_as(&name, &[("a", "Mail")], true, false, shown, cx);
        rig.refuse(&["Desktop", "Documents"]);
        rig.rig.window.simulate_resize(size(px(width), px(800.0)));
        rig.rig.window.run_until_parked();
        rig.redraw();
        let blank = rig.bounds(NOTICE).expect("with a blank field");
        rig.assert_height_counts(blank);
        let chip_rows = rig.view(|view| view.chip_rows);
        rig.assert_first_height_counts(shown, width);
        rig.rig.advance(OPEN_GUARD);

        rig.rig.click_chip(Filter::Files);
        let rows = rig.view(|view| view.chip_rows) - chip_rows;
        assert_eq!(rows, usize::from(shown == Presentation::Popover));
        let mut under_files = blank;
        under_files.origin.y += px(rows as f32 * (logic::CHIP_HEIGHT + tokens::GAP));
        assert_eq!(rig.bounds(NOTICE), Some(under_files), "{shown:?}: Files");
        assert!(!rig.holds_every());
        rig.rig.click_chip(Filter::All);
        assert_eq!(rig.bounds(NOTICE), Some(blank), "{shown:?}: All again");
        assert!(!rig.holds_every());

        rig.rig.window.simulate_input("report");
        rig.wait("the files", |rig| rig.titles().len() == 2);
        assert_eq!(rig.bounds(NOTICE), Some(blank), "{shown:?}: a text");
        rig.assert_height_counts(blank);
    }
}

#[gpui::test]
fn under_all_the_rows_are_held_when_it_comes_or_goes_by_itself(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-refused-all-hold", &[], true, false, cx);
    rig.rig.window.simulate_input("report");
    rig.wait("the files", |rig| rig.titles().len() == 2);
    rig.rig.advance(OPEN_GUARD);
    assert!(!rig.holds_every());
    rig.refuse(&["Desktop"]);
    assert!(rig.lines() > 0 && rig.holds_every(), "it comes");
    rig.rig.advance(OPEN_GUARD);
    assert!(!rig.holds_every());
    rig.disk.set(|world| world.unusable.clear());
    rig.leave_and_return();
    rig.wait("the notice goes", |rig| rig.lines() == 0);
    assert!(rig.holds_every(), "it goes");
}

#[gpui::test]
fn under_all_the_keyboard_reaches_its_button_and_goes_back_to_the_field(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-refused-all-keys", &[], true, false, cx);
    rig.refuse(&["Desktop"]);
    let to_button = "tab ".repeat(Filter::ALL.len() + 1);
    rig.rig.keys(&format!("{to_button}enter"));
    let system = rig.rig.system.clone();
    wait_for("Enter", || {
        system.get(|world| world.folder_access_opened) == 1
    });
    assert!(!rig.rig.field_focused());
    rig.disk.set(|world| world.unusable.clear());
    rig.leave_and_return();
    rig.wait("the notice goes", |rig| rig.bounds(NOTICE).is_none());
    assert!(rig.rig.field_focused());
}

#[gpui::test]
fn the_field_gets_the_keyboard_when_the_notice_goes_with_it(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-refused-focus", &[], true, false, cx);
    rig.refuse(&["Desktop"]);
    rig.rig.click_chip(Filter::Files);
    let to_button = "tab ".repeat(Filter::ALL.len() + 2);
    rig.rig.keys(&format!("{to_button}enter"));
    let system = rig.rig.system.clone();
    wait_for("Enter", || {
        system.get(|world| world.folder_access_opened) == 1
    });
    assert!(!rig.rig.field_focused());
    rig.disk.set(|world| world.unusable.clear());
    rig.leave_and_return();
    rig.wait("the notice goes", |rig| rig.bounds(NOTICE).is_none());
    assert!(rig.rig.field_focused());
    rig.rig.window.simulate_input("r");
    assert_eq!(rig.view(|view| view.query.clone()), "r");
}

#[cfg(unix)]
impl FileRig {
    /// Chooses the empty folders `names` too, after `docs` when `with_docs`; the system lets the
    /// app look at them and refuses their listing, as macOS does.
    fn refuse_listing(&mut self, names: &[&str], with_docs: bool) {
        let refused: Vec<_> = names.iter().map(|name| self.dir.join(name)).collect();
        for folder in &refused {
            std::fs::create_dir_all(folder).unwrap();
        }
        let docs = with_docs.then(|| self.dir.join("docs"));
        self.disk.set(|world| world.refused = refused.clone());
        let folders: Vec<_> = docs.iter().chain(&refused).map(PathBuf::as_path).collect();
        self.set(true, &folders);
        self.wait_refusals(names.len());
    }

    /// Waits for `count` folders that are refused themselves; Linux has no privacy rules.
    fn wait_refusals(&mut self, count: usize) {
        self.wait("the refusals", |rig| {
            let is_refused =
                |state| matches!(state, FolderState::PrivacyRefused | FolderState::NoRights);
            let folders = rig.files.folders().into_iter();
            folders
                .filter(|status| is_refused(status.state.clone()))
                .count()
                == count
        });
        self.settle_disk();
        self.settle();
    }

    /// Reads the folder `name`, refused and the last one, again by each way there is and checks
    /// that no line tells of it.
    fn assert_read_again_in_silence(&mut self, name: &'static str, at: &str) {
        let opening: fn(&mut Self) = |rig| rig.rig.reopen();
        let ways = [
            ("an opening", opening),
            ("a refresh", Self::refresh_folders),
            ("a return", Self::leave_and_return),
        ];
        let is_private = self.refused() > 0;
        for (way, read) in ways.into_iter().take(if is_private { 3 } else { 2 }) {
            let at = format!("{at}: {way}");
            self.type_anew("mail", None);
            self.settle_disk();
            self.settle();
            assert_eq!(
                (self.titles(), self.rig.line()),
                (vec!["Mail".into()], None)
            );
            let height = self.view(|view| view.height());
            self.disk.set(|world| world.stuck_walks = vec![name]);
            read(self);
            self.type_anew("mail", None);
            self.wait("the walk stands still", |rig| {
                rig.disk.get(|world| world.standing == [name])
            });
            self.settle();
            let status = self.files.folders().pop().expect("chosen");
            assert_eq!(status.state, FolderState::Reading, "{at}");
            assert_eq!(self.rig.line(), None, "{at}");
            assert_eq!(self.view(|view| view.height()), height, "{at}");
            let model = self.rig.model.clone();
            let folder = status.chosen;
            let is_first = (self.rig.window).read(|cx| model.read(cx).is_first_reading(&folder));
            assert!(is_first, "{at}: for the guard of the question");
            self.disk.set(|world| world.stuck_walks.clear());
            self.settle_disk();
            self.settle();
        }
    }
}

/// The refusal of the fake disk is the error 1, which is none for Windows.
#[cfg(unix)]
#[gpui::test]
fn a_refused_folder_that_is_read_again_has_no_line(cx: &mut TestAppContext) {
    for with_docs in [true, false] {
        let name = format!("launcher-refused-again-{with_docs}");
        let mut rig = FileRig::open(&name, &[("a", "Mail")], true, false, cx);
        rig.refuse_listing(&["Desktop"], with_docs);
        rig.assert_read_again_in_silence("Desktop", &format!("docs {with_docs}"));
    }
}

#[cfg(unix)]
#[gpui::test]
fn a_folder_without_rights_that_is_read_again_has_no_line(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let mut rig = FileRig::open("launcher-no-rights", &[("a", "Mail")], true, false, cx);
    let [docs, closed] = ["docs", "closed"].map(|name| rig.dir.join(name));
    std::fs::create_dir_all(&closed).unwrap();
    let set_mode = |mode| {
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    set_mode(0o000);
    // Root may list it all the same.
    if std::fs::read_dir(&closed).is_err() {
        rig.set(true, &[&docs, &closed]);
        rig.wait_refusals(1);
        rig.assert_read_again_in_silence("closed", "no rights");
    }
    set_mode(0o700);
}

/// Only there does a return to the window read a refused folder again.
#[cfg(target_os = "macos")]
#[gpui::test]
fn folders_that_the_user_allowed_are_told_to_be_read_until_that_ends(cx: &mut TestAppContext) {
    const OWN: [&str; 3] = ["Desktop", "Documents", "Downloads"];
    for with_docs in [true, false] {
        let name = format!("launcher-refused-allowed-{with_docs}");
        let mut rig = FileRig::open(&name, &[("a", "Mail")], true, false, cx);
        rig.refuse_listing(&OWN, with_docs);
        rig.rig.click_chip(Filter::Files);
        rig.rig.window.simulate_input("letter");
        let no_match = Some(StateLine::NoMatch(Filter::Files));
        rig.wait("nothing is found", |rig| rig.rig.line() == no_match);
        rig.settle_disk();
        rig.settle();
        assert_eq!(rig.rig.line(), no_match);

        std::fs::write(rig.dir.join("Downloads").join("Letter.txt"), "").unwrap();
        rig.disk.set(|world| {
            world.refused.clear();
            world.stuck_walks = OWN.to_vec();
        });
        rig.leave_and_return();
        for (place, folder) in OWN.into_iter().enumerate() {
            rig.wait("the walk stands still", |rig| {
                rig.disk.get(|world| world.standing == [folder])
            });
            rig.settle();
            assert!(rig.titles().is_empty());
            assert_eq!(rig.rig.line(), Some(StateLine::ReadingFolders), "{folder}");
            if place + 1 < OWN.len() {
                let rest = OWN[place + 1..].to_vec();
                rig.disk.set(|world| world.stuck_walks = rest);
            }
        }
        let lines = Rc::new(std::cell::RefCell::new(Vec::new()));
        let view = rig.rig.view.clone();
        let _seen = rig.rig.window.update(|_, cx| {
            let lines = lines.clone();
            cx.observe(&view, move |view, cx| {
                let rows = view.read(cx).rows.keys();
                lines.borrow_mut().extend(rows.iter().cloned());
            })
        });
        rig.disk.set(|world| world.stuck_walks.clear());
        rig.wait("the file", |rig| rig.titles() == ["Letter.txt"]);
        let is_none_found = |row: &Row| matches!(row, Row::State(StateLine::NoMatch(_)));
        assert!(
            !lines.borrow().iter().any(is_none_found),
            "docs {with_docs}"
        );
        rig.settle();
        assert_eq!((rig.refused(), rig.rig.line()), (0, None));
    }
}
