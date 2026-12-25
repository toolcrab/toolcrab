//! The typed text over the way to the system's settings and back.

use toolcrab_ui::opener;

use super::super::kept::KEPT_FOR;
use super::card::note_opener;
use super::files::FileRig;
use super::refused::OPEN;
use super::*;

const INVOICES: [&str; 2] = ["Invoice Anna.txt", "Invoice Boris.txt"];

impl FileRig {
    /// Types "invoice" under Files in the popover while the notice shows.
    fn with_invoices(name: &str, cx: &mut TestAppContext) -> Self {
        Self::with_invoices_in(Presentation::Popover, name, cx)
    }

    /// [`Self::with_invoices`] in a section shown as `presentation`.
    fn with_invoices_in(presentation: Presentation, name: &str, cx: &mut TestAppContext) -> Self {
        let mut rig = Self::open_as(name, &[("a", "Mail")], true, false, presentation, cx);
        for name in INVOICES {
            std::fs::write(rig.dir.join("docs").join(name), "").unwrap();
        }
        rig.refuse(&["Desktop"]);
        rig.refresh_folders();
        rig.rig.click_chip(Filter::Files);
        rig.rig.window.simulate_input("invoice");
        rig.wait_invoices();
        rig
    }

    fn wait_invoices(&mut self) {
        self.wait("the invoices", |rig| {
            let mut titles = rig.titles();
            titles.sort();
            titles == INVOICES
        });
    }

    /// The text of the field itself, what the section searches for, and the filter.
    fn search_of(&mut self, view: &Entity<LauncherSection>) -> (String, String, Filter) {
        self.rig.window.read(|cx| {
            let view = view.read(cx);
            let field = view.search.read(cx).value().to_string();
            (field, view.query.clone(), view.filter)
        })
    }

    #[track_caller]
    fn assert_search(&mut self, text: &str, filter: Filter) {
        let view = self.rig.view.clone();
        let expected = (text.to_string(), text.to_string(), filter);
        assert_eq!(self.search_of(&view), expected);
    }

    /// Closes the window, opens a section as `presentation` and compares its text and filter.
    #[track_caller]
    fn assert_next(&mut self, presentation: Presentation, text: &str, filter: Filter) {
        let _old = self.open_another_as(presentation);
        self.assert_search(text, filter);
    }

    fn pass_seconds(&mut self, seconds: u64) {
        self.rig.system.set(|world| world.clock += seconds);
    }
}

#[gpui::test]
fn kept_text_and_filter_come_back_once_in_the_next_window(cx: &mut TestAppContext) {
    let mut rig = FileRig::with_invoices("launcher-kept-once", cx);
    rig.click_on(OPEN);
    rig.pass_seconds(KEPT_FOR);
    let _first = rig.open_another_as(Presentation::Popover);
    rig.assert_search("invoice", Filter::Files);
    rig.wait_invoices();
    let _second = rig.open_another_as(Presentation::Popover);
    rig.assert_search("", Filter::All);
}

#[gpui::test]
fn kept_text_has_the_cursor_after_it(cx: &mut TestAppContext) {
    let mut rig = FileRig::with_invoices("launcher-kept-cursor", cx);
    rig.click_on(OPEN);
    let _old = rig.open_another_as(Presentation::Popover);
    rig.rig.window.simulate_input(" anna");
    rig.assert_search("invoice anna", Filter::Files);
    rig.wait_titles(&["Invoice Anna.txt"]);
}

#[gpui::test]
fn kept_text_is_forgotten_after_its_time(cx: &mut TestAppContext) {
    let mut rig = FileRig::with_invoices("launcher-kept-late", cx);
    rig.click_on(OPEN);
    rig.pass_seconds(KEPT_FOR + 1);
    let _old = rig.open_another_as(Presentation::Popover);
    rig.assert_search("", Filter::All);
}

#[gpui::test]
fn kept_is_nothing_by_a_section_closed_without_the_button(cx: &mut TestAppContext) {
    let mut rig = FileRig::with_invoices("launcher-kept-nothing", cx);
    let _old = rig.open_another_as(Presentation::Popover);
    rig.assert_search("", Filter::All);
}

#[gpui::test]
fn kept_text_waits_for_the_user_when_an_agent_opens_the_launcher(cx: &mut TestAppContext) {
    let mut rig = FileRig::with_invoices("launcher-kept-agent", cx);
    rig.click_on(OPEN);
    let model = rig.rig.model.clone();
    let mut built = None;
    let handle = rig
        .rig
        .window
        .open_window(size(px(308.0), px(400.0)), |window, cx| {
            opener::run_for_agent(cx, |cx| opener::note_shown(window, cx));
            let close: CloseSection = Rc::new(|_, _| {});
            let section =
                cx.new(|cx| LauncherSection::new(model, close, Presentation::Popover, window, cx));
            built = Some(section.clone());
            Root::new(section, window, cx)
        });
    rig.rig.window.run_until_parked();
    let by_agent = built.unwrap();
    let is_drawn = rig
        .rig
        .window
        .read(|cx| by_agent.read(cx).shown.is_some() && by_agent.read(cx).awaits_user);
    assert!(is_drawn, "drawn, and no user asked for it");
    let empty = (String::new(), String::new(), Filter::All);
    assert_eq!(rig.search_of(&by_agent), empty);
    let mut window = VisualTestContext::from_window(handle.into(), &rig.rig.window);
    window.update(|window, _| window.remove_window());

    let _old = rig.open_another_as(Presentation::Popover);
    rig.assert_search("invoice", Filter::Files);
}

#[gpui::test]
fn kept_text_comes_when_the_user_asks_for_the_window_an_agent_opened(cx: &mut TestAppContext) {
    let mut rig = FileRig::with_invoices("launcher-kept-agent-same", cx);
    rig.click_on(OPEN);
    let view = rig.rig.view.clone();
    rig.rig.window.update(|window, cx| {
        view.update(cx, |view, cx| {
            // As a page left with an empty field.
            view.search
                .update(cx, |search, cx| search.set_value("", window, cx));
            view.query.clear();
        });
    });
    note_opener(&mut rig, true);
    rig.rig.reopen();
    rig.assert_search("", Filter::All);
    note_opener(&mut rig, false);
    rig.assert_search("invoice", Filter::Files);
}

#[gpui::test]
fn kept_text_is_not_doubled_in_a_section_that_stays(cx: &mut TestAppContext) {
    let mut rig = FileRig::with_invoices("launcher-kept-stays", cx);
    let page = rig.rig.view.clone();
    rig.click_on(OPEN);
    rig.rig.window.run_until_parked();
    rig.assert_search("invoice", Filter::Files);
    rig.rig.reopen();
    rig.assert_search("invoice", Filter::All);

    let read = |surface: &Entity<Surface>, window: &VisualTestContext| {
        window.read(|cx| surface.read(cx).section.clone())
    };
    let (surface, window) = rig.open_window_as(Presentation::Popover);
    window.run_until_parked();
    let other = read(&surface, &window);
    let expected = ("invoice".to_string(), "invoice".to_string(), Filter::Files);
    assert_eq!(rig.search_of(&other), expected);
    let (surface, window) = rig.open_window_as(Presentation::Popover);
    window.run_until_parked();
    let third = read(&surface, &window);
    let empty = (String::new(), String::new(), Filter::All);
    assert_eq!(rig.search_of(&third), empty);
    assert_eq!(rig.search_of(&page).0, "invoice");
}

#[gpui::test]
fn kept_text_is_forgotten_when_the_user_searches_on(cx: &mut TestAppContext) {
    let mut rig = FileRig::with_invoices("launcher-kept-typed", cx);
    rig.click_on(OPEN);
    rig.rig.keys("escape");
    rig.assert_search("", Filter::Files);
    rig.rig.reopen();
    rig.assert_search("", Filter::All);
}

#[gpui::test]
fn kept_text_of_the_launcher_window_is_not_taken_by_the_island(cx: &mut TestAppContext) {
    let mut rig = FileRig::with_invoices_in(Presentation::Centre, "launcher-kept-hover", cx);
    rig.click_on(OPEN);
    rig.assert_next(Presentation::Island, "", Filter::All);
    rig.assert_next(Presentation::Centre, "invoice", Filter::Files);
}

#[gpui::test]
fn kept_text_of_a_panel_is_not_taken_by_the_page(cx: &mut TestAppContext) {
    let mut rig = FileRig::with_invoices("launcher-kept-page", cx);
    rig.click_on(OPEN);
    rig.assert_next(Presentation::Window, "", Filter::All);
    rig.rig.reopen();
    rig.assert_search("", Filter::All);
    rig.assert_next(Presentation::Popover, "invoice", Filter::Files);
}

#[gpui::test]
fn kept_text_goes_between_the_popover_and_the_launcher_window(cx: &mut TestAppContext) {
    let mut rig = FileRig::with_invoices("launcher-kept-panels", cx);
    rig.click_on(OPEN);
    rig.assert_next(Presentation::Centre, "invoice", Filter::Files);
    rig.click_on(OPEN);
    rig.assert_next(Presentation::Popover, "invoice", Filter::Files);
}

#[gpui::test]
fn kept_text_of_the_island_waits_for_the_island(cx: &mut TestAppContext) {
    let mut rig = FileRig::with_invoices_in(Presentation::Island, "launcher-kept-island", cx);
    rig.click_on(OPEN);
    for panel in [Presentation::Popover, Presentation::Centre] {
        rig.assert_next(panel, "", Filter::All);
        // An empty field does not take the place of what is kept.
        rig.click_on(OPEN);
    }
    rig.assert_next(Presentation::Island, "invoice", Filter::Files);
}

#[gpui::test]
fn kept_text_of_the_island_stays_over_an_opening_by_hover(cx: &mut TestAppContext) {
    let mut rig = FileRig::with_invoices_in(Presentation::Island, "launcher-kept-hovered", cx);
    rig.click_on(OPEN);
    let model = rig.rig.model.clone();
    let mut built = None;
    let handle = rig
        .rig
        .window
        .open_window(size(px(308.0), px(400.0)), |window, cx| {
            opener::note_hovered(window, cx);
            let close: CloseSection = Rc::new(|_, _| {});
            let section =
                cx.new(|cx| LauncherSection::new(model, close, Presentation::Island, window, cx));
            built = Some(section.clone());
            Root::new(section, window, cx)
        });
    rig.rig.window.run_until_parked();
    let hovered = built.unwrap();
    let is_drawn = (rig.rig.window).read(|cx| hovered.read(cx).shown.is_some());
    assert!(is_drawn);
    let empty = (String::new(), String::new(), Filter::All);
    assert_eq!(rig.search_of(&hovered), empty);

    // The user goes on to work in it.
    let mut window = VisualTestContext::from_window(handle.into(), &rig.rig.window);
    window.update(|window, cx| {
        opener::note_shown(window, cx);
        window.refresh();
    });
    window.run_until_parked();
    assert_eq!(rig.search_of(&hovered), empty);
    window.update(|window, _| window.remove_window());

    rig.assert_next(Presentation::Island, "invoice", Filter::Files);
}

#[gpui::test]
fn kept_is_nothing_by_the_page(cx: &mut TestAppContext) {
    let mut rig = FileRig::with_invoices_in(Presentation::Window, "launcher-kept-by-page", cx);
    rig.click_on(OPEN);
    rig.assert_search("invoice", Filter::Files);
    rig.assert_next(Presentation::Popover, "", Filter::All);
}

#[gpui::test]
fn kept_is_nothing_by_an_empty_field(cx: &mut TestAppContext) {
    let mut rig = FileRig::with_invoices("launcher-kept-empty", cx);
    rig.rig.keys("escape");
    rig.assert_search("", Filter::Files);
    rig.click_on(OPEN);
    rig.assert_next(Presentation::Centre, "", Filter::All);

    rig.rig.click_chip(Filter::Files);
    rig.rig.window.simulate_input("  ");
    rig.assert_search("  ", Filter::Files);
    rig.click_on(OPEN);
    rig.assert_next(Presentation::Popover, "", Filter::All);
}

impl FileRig {
    /// What a panel does with the section before a press outside or a loss of the keyboard closes it.
    fn leave(&mut self) {
        let view = self.rig.view.clone().into();
        (self.rig.window).update(|_, cx| super::super::contract::keep_search_of(&view, cx));
    }
}

#[gpui::test]
fn kept_text_of_a_panel_that_closed_during_the_first_reading(cx: &mut TestAppContext) {
    let (name, apps) = ("launcher-kept-reading", [("a", "Mail")]);
    let mut rig = FileRig::open_as(name, &apps, true, true, Presentation::Popover, cx);
    let docs = rig.dir.join("docs");
    rig.disk.set(|world| world.guarded = vec![docs]);
    rig.rig.click_chip(Filter::Files);
    rig.rig.window.simulate_input("invoice");
    let model = rig.rig.model.clone();
    let is_first =
        |rig: &mut FileRig| (rig.rig.window).read(|cx| model.read(cx).has_first_reading());
    assert!(is_first(&mut rig));
    rig.leave();
    let _first = rig.open_another_as(Presentation::Popover);
    rig.assert_search("invoice", Filter::Files);

    // Closed by Esc: the panel asks for nothing.
    let _second = rig.open_another_as(Presentation::Popover);
    rig.assert_search("", Filter::All);

    rig.rig.window.simulate_input("invoice");
    rig.disk.set(|world| world.stuck_walks.clear());
    rig.wait("the end of the first reading", |rig| !is_first(rig));
    rig.leave();
    let _third = rig.open_another_as(Presentation::Popover);
    rig.assert_search("", Filter::All);
}

#[gpui::test]
fn kept_is_nothing_by_a_panel_that_closed_while_no_guarded_folder_was_read(
    cx: &mut TestAppContext,
) {
    let (name, apps) = ("launcher-kept-unguarded", [("a", "Mail")]);
    let mut rig = FileRig::open_as(name, &apps, true, true, Presentation::Popover, cx);
    let dir = rig.dir.join("");
    for guarded in [vec![], vec![dir.join("Desktop"), dir.join("docs 2")]] {
        rig.disk.set(|world| world.guarded = guarded.clone());
        rig.rig.window.simulate_input("invoice");
        rig.leave();
        let _old = rig.open_another_as(Presentation::Popover);
        rig.assert_search("", Filter::All);
    }
    // The question comes for one inside a guarded folder and for one that holds it.
    for guarded in [dir.clone(), dir.join("docs/Desktop")] {
        rig.disk.set(|world| world.guarded = vec![guarded]);
        rig.rig.window.simulate_input("invoice");
        rig.leave();
        let _old = rig.open_another_as(Presentation::Popover);
        rig.assert_search("invoice", Filter::All);
        rig.rig.keys("escape");
    }
}

#[gpui::test]
fn a_question_is_told_at_once_and_never_without_a_model_or_the_search(cx: &mut TestAppContext) {
    use super::super::contract::{LauncherUi, may_be_asking};
    let mut rig = FileRig::open("launcher-asking", &[("a", "Mail")], false, false, cx);
    let docs = rig.dir.join("docs");
    rig.disk.set(|world| {
        world.guarded = vec![docs.clone()];
        world.stuck_listings = vec!["docs"];
    });
    let asks = |rig: &mut FileRig| rig.rig.window.read(may_be_asking);
    assert!(!asks(&mut rig), "no model");
    let model = rig.rig.model.clone();
    let files = rig.rig.window.read(|cx| model.read(cx).files.clone());
    rig.rig
        .window
        .update(|_, cx| cx.set_global(LauncherUi(model)));
    files.refresh();
    assert!(!asks(&mut rig), "the search is off");

    files.set_folders(true, vec![docs]);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while rig.disk.get(|world| world.listings.is_empty()) {
        assert!(std::time::Instant::now() < deadline, "no first listing");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(asks(&mut rig), "before the model has looked again");
    rig.disk.set(|world| world.stuck_listings.clear());
    rig.wait("the answer", |rig| !asks(rig));
}
