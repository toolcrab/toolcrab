//! The notice about folders the system does not let Toolcrab read: when it shows, how it fits,
//! and what a return from the system's settings does.

use toolcrab_ui::i18n;

use super::files::FileRig;
use super::*;
use crate::service::files::roots::FolderState;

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

    /// How many folders the model knows as refused.
    fn refused(&mut self) -> usize {
        let model = self.rig.model.clone();
        self.rig.window.read(|cx| model.read(cx).refused.len())
    }

    fn notice(&mut self) -> Option<String> {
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
}

#[gpui::test]
fn it_shows_under_files_only_and_goes_when_the_user_comes_back_with_the_access(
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
    for filter in [Filter::All, Filter::Apps, Filter::Actions] {
        rig.rig.click_chip(filter);
        assert_eq!(
            (rig.notice(), rig.bounds(NOTICE)),
            (None, None),
            "{filter:?}"
        );
    }
    rig.rig.click_chip(Filter::Files);
    let text = rig.notice().expect("shown");
    assert!(text.contains(": Desktop, Documents. "), "{text}");
    assert!(rig.bounds(NOTICE).is_some());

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
fn the_button_opens_the_settings_by_a_click_and_by_the_keyboard(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-refused-keys", &[("a", "Mail")], true, false, cx);
    rig.refuse(&["Desktop"]);
    rig.rig.click_chip(Filter::Files);
    let opened = |rig: &FileRig| rig.rig.system.get(|world| world.folder_access_opened);
    let button = rig.bounds(OPEN).expect("drawn").center();
    rig.rig.click(button.x.into(), button.y.into());
    assert_eq!(opened(&rig), 1);
    assert!(rig.rig.field_focused());
    // After the chips and the refresh button.
    let to_button = "tab ".repeat(Filter::ALL.len() + 2);
    rig.rig.keys(&format!("{to_button}enter"));
    assert_eq!(opened(&rig), 2);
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

                let (height, rows) = rig.view(|view| {
                    let rows = logic::rows_height(view.rows.keys(), view.layout);
                    (view.height(), rows)
                });
                let list = notice.bottom() + px(tokens::GAP);
                assert_eq!(list + px(rows), px(height), "{why}: the height counts it");
            }
        }
    }
}
