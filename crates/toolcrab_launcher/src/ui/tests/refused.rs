//! The notice about folders the system does not let Toolcrab read: when it shows, how it fits,
//! and what a return from the system's settings does.

use toolcrab_ui::i18n;

use super::files::FileRig;
use super::*;
use crate::service::files::roots::FolderState;
use crate::service::files::service::tests::slow_files;
use crate::service::launcher::tests::{FileCall, wait_for};

const NOTICE: &str = "launcher-refused";
const TEXT: &str = "launcher-refused-text";
const OPEN: &str = "launcher-refused-open";

impl FileRig {
    /// Chooses the folders `names` too, before `docs`; the system refuses these.
    fn refuse(&mut self, names: &[&'static str]) {
        let refused = names
            .iter()
            .map(|name| (*name, FolderState::PrivacyRefused));
        let refused = refused.collect();
        self.disk.set(|world| world.unusable = refused);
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
        self.view(|view| view.refused_lines)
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
    // The walk meets the refusal and ends; its result waits for the time.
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
    // After the chips and the refresh button.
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
        // With the strip of times and a file under the notice.
        rig.rig.window.simulate_input("report");
        rig.wait("the files", |rig| rig.titles().len() == 2);
        for width in widths {
            for locale in i18n::available() {
                let why = format!("{shown:?} {width} {locale}");
                let window = &mut rig.rig.window;
                window.update(|_, cx| cx.set_global(ShownLocale(locale)));
                window.simulate_resize(size(px(width), px(800.0)));
                window.run_until_parked();
                // The rows follow the width one frame later.
                rig.redraw();

                let text = rig.notice().expect(&why);
                assert!(!text.contains("launcher."), "{why}: {text}");
                let lines = rig.view(|view| view.refused_lines);
                assert!((1..=8).contains(&lines), "{why}: {lines} lines");
                let notice = rig.bounds(NOTICE).expect(&why);
                let (words, button) = (rig.bounds(TEXT).unwrap(), rig.bounds(OPEN).unwrap());
                assert_eq!(words.size.height, px(lines as f32 * 18.0), "{why}");
                assert!(rig.strip().bottom() < notice.top(), "{why}");
                assert!(words.top() > notice.top() && words.bottom() < button.top());
                assert!(button.bottom() < notice.bottom(), "{why}");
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
    // The access came while the section was away.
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
        let layout = Layout::of(shown);
        let model = rig.rig.model.clone();
        let window = &mut rig.rig.window;
        let first = window.read(|cx| model.read(cx).first_height(layout, width, cx));
        assert_eq!(first, rig.rig.height(), "{shown:?}: before the view exists");
        let unseen = rig.rig.window.update(|window, cx| {
            let close: CloseSection = Rc::new(|_, _| {});
            let new = cx.new(|cx| LauncherSection::new(model, close, shown, window, cx));
            new.read(cx).refused_lines
        });
        assert!(unseen > 0, "{shown:?}: before the view is drawn");
        // It came by itself a moment ago.
        rig.rig.advance(OPEN_GUARD);

        rig.rig.click_chip(Filter::Files);
        // The refresh button after the chips takes a row of its own in the narrow section.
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
