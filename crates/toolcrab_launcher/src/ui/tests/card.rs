//! The card that offers folders: what it offers, what a click stores and how it fits.

use std::path::PathBuf;

use serde_json::Value;
use toolcrab_core::setting;
use toolcrab_platform::UserFolders;
use toolcrab_ui::{i18n, line_width};

use super::files::FileRig;
use super::*;
use crate::service::files::roots::FolderState;

pub(super) const NAMES: [&str; 3] = ["Desktop", "Documents", "Downloads"];
const CARD: &str = "launcher-card";
const TITLE: &str = "launcher-card-title";
const TEXT: &str = "launcher-card-text";
const BOXES: [&str; 3] = [
    "launcher-card-folder-0",
    "launcher-card-folder-1",
    "launcher-card-folder-2",
];
const CONFIRM: &str = "launcher-card-confirm";
const MORE: &str = "launcher-card-more";

/// What the host was asked to store and which settings pages it was asked to show, in order.
#[derive(Default)]
struct Asked {
    stored: Vec<(String, Value)>,
    pages: Vec<&'static str>,
}

impl Global for Asked {}

fn store(name: &str, value: Value, cx: &mut App) {
    let specs = crate::settings();
    let spec = specs.iter().find(|spec| spec.name() == name).unwrap();
    setting::put(&mut cx.global_mut::<TestSettings>().0, spec, &value).unwrap();
    let stored = &mut cx.global_mut::<Asked>().stored;
    stored.push((name.to_string(), value));
    cx.refresh_windows();
}

/// Offers the folders `NAMES` in `dir`, or none, as `install` does, and records what is stored.
pub(super) fn offer(rig: &mut Rig, dir: Option<&Path>) {
    let folder = |name| dir.map(|dir| dir.join(name));
    let folders = UserFolders {
        desktop: folder(NAMES[0]),
        documents: folder(NAMES[1]),
        downloads: folder(NAMES[2]),
    };
    let model = rig.model.clone();
    rig.window.update(|_, cx| {
        cx.set_global(Asked::default());
        let host = cx.global_mut::<Host>();
        host.store = store;
        host.show_settings = |page, cx| cx.global_mut::<Asked>().pages.push(page);
        model.update(cx, |model, _| model.offer_folders(&folders));
    });
}

/// The section of [`Rig::ready`] in a window that shows the whole card for three folders: the
/// user switched the search off before any was chosen.
fn ready(name: &str, shown: Presentation, cx: &mut TestAppContext) -> Rig {
    let mut rig = Rig::ready(name, shown, cx);
    offer(&mut rig, Some(Path::new(ROOT)));
    write(&mut rig, &[("files", json!(false))]);
    resize(&mut rig, 308.0);
    rig.click_chip(Filter::Files);
    rig
}

/// Makes `values` all that the config holds for the launcher.
fn write(rig: &mut Rig, values: &[(&str, Value)]) {
    let mut settings = Settings::default();
    let specs = crate::settings();
    for (key, value) in values {
        let spec = specs.iter().find(|spec| spec.key == *key).unwrap();
        setting::put(&mut settings, spec, value).unwrap();
    }
    rig.window
        .update(|_, cx| cx.set_global(TestSettings(settings)));
}

/// Absolute on every OS, and not there.
const ROOT: &str = if cfg!(windows) {
    r"C:\no such home"
} else {
    "/no such home"
};

fn resize(rig: &mut Rig, width: f32) {
    rig.window.simulate_resize(size(px(width), px(800.0)));
    rig.window.run_until_parked();
}

fn drawn(rig: &mut Rig, selector: &'static str) -> Option<Bounds<Pixels>> {
    rig.window.debug_bounds(selector)
}

#[track_caller]
fn click(rig: &mut Rig, selector: &'static str) {
    let center = drawn(rig, selector).expect(selector).center();
    rig.click(center.x.into(), center.y.into());
}

pub(super) fn stored(rig: &mut Rig) -> Vec<(String, Value)> {
    rig.window.read(|cx| cx.global::<Asked>().stored.clone())
}

fn pages(rig: &mut Rig) -> Vec<&'static str> {
    rig.window.read(|cx| cx.global::<Asked>().pages.clone())
}

/// What a confirmation stores with these folders of `dir` checked.
fn choice(dir: &Path, names: &[&str]) -> Vec<(String, Value)> {
    let folders: Vec<PathBuf> = names.iter().map(|name| dir.join(name)).collect();
    vec![
        ("launcher.folders".into(), json!(folders)),
        ("launcher.files".into(), json!(true)),
    ]
}

pub(super) fn has_card(rig: &mut Rig) -> bool {
    rig.window.read(|cx| {
        let keys = rig.view.read(cx).rows.keys();
        keys.iter().any(|row| matches!(row, Row::Card { .. }))
    })
}

#[gpui::test]
fn a_blank_field_has_the_card_under_files_only(cx: &mut TestAppContext) {
    let mut rig = ready("launcher-card-chips", Presentation::Window, cx);
    for filter in [Filter::All, Filter::Files, Filter::Apps, Filter::Actions] {
        rig.click_chip(filter);
        let expected = filter == Filter::Files;
        assert_eq!(has_card(&mut rig), expected, "{filter:?}");
        assert_eq!(drawn(&mut rig, CARD).is_some(), expected, "{filter:?}");
    }
    rig.click_chip(Filter::All);
    assert_eq!(rig.state().2, ALL, "the apps stay as they are");
    rig.click_chip(Filter::Files);
    rig.window.simulate_input("mail");
    assert!(has_card(&mut rig), "typing does not take it away");
    assert_eq!(rig.line(), None);
    let newest = rig.window.read(|cx| rig.view.read(cx).answer.newest);
    assert_eq!(newest, 0, "nothing is asked of the file search");
    assert!(stored(&mut rig).is_empty());
}

#[gpui::test]
fn the_button_stores_the_checked_folders_and_then_the_switch(cx: &mut TestAppContext) {
    let root = Path::new(ROOT);
    let mut rig = ready("launcher-card-store", Presentation::Window, cx);
    click(&mut rig, BOXES[1]);
    assert!(stored(&mut rig).is_empty(), "a check mark stores nothing");
    click(&mut rig, CONFIRM);
    assert_eq!(stored(&mut rig), choice(root, &[NAMES[0], NAMES[2]]));
    assert!(drawn(&mut rig, CARD).is_none() && rig.field_focused());
}

#[gpui::test]
fn a_check_box_takes_the_first_click_of_a_row_and_each_key(cx: &mut TestAppContext) {
    let mut rig = ready("launcher-card-row", Presentation::Window, cx);
    let is_checked = |rig: &mut Rig| {
        let folder = Path::new(ROOT).join(NAMES[0]);
        let view = rig.view.clone();
        (rig.window).read(|cx| view.read(cx).checked_folders(cx).contains(&folder))
    };
    let center = drawn(&mut rig, BOXES[0]).unwrap().center();
    let (x, y) = (center.x.into(), center.y.into());
    for click_count in [2, 3] {
        rig.click_number(click_count, x, y);
        assert!(is_checked(&mut rig), "begun elsewhere, {click_count}");
    }
    for click_count in [1, 2, 3] {
        rig.click_number(click_count, x, y);
        assert!(!is_checked(&mut rig), "a triple click, {click_count}");
    }
    rig.click_number(1, x, y);
    assert!(is_checked(&mut rig), "a click of its own");
    let to_first_box = "tab ".repeat(Filter::ALL.len() + 1);
    rig.keys(&format!("{to_first_box}space"));
    assert!(!is_checked(&mut rig), "Space");
    rig.keys("enter");
    assert!(is_checked(&mut rig), "Enter");
}

#[gpui::test]
fn the_button_takes_the_first_click_of_a_row(cx: &mut TestAppContext) {
    let mut rig = ready("launcher-card-confirm-row", Presentation::Window, cx);
    let center = drawn(&mut rig, CONFIRM).unwrap().center();
    let (x, y) = (center.x.into(), center.y.into());
    for click_count in [2, 3] {
        rig.click_number(click_count, x, y);
        assert!(stored(&mut rig).is_empty(), "elsewhere, {click_count}");
        assert!(has_card(&mut rig), "elsewhere, {click_count}");
    }
    for click_count in [1, 2, 3] {
        rig.click_number(click_count, x, y);
        let once = choice(Path::new(ROOT), &NAMES);
        assert_eq!(stored(&mut rig), once, "a triple click, {click_count}");
    }
    assert!(!has_card(&mut rig) && pages(&mut rig).is_empty());
    assert!(rig.launched().is_empty() && rig.ran().is_empty());
}

#[gpui::test]
fn all_folders_are_checked_at_first_and_none_checked_stores_nothing(cx: &mut TestAppContext) {
    let mut rig = ready("launcher-card-none", Presentation::Window, cx);
    for folder in BOXES {
        click(&mut rig, folder);
    }
    click(&mut rig, CONFIRM);
    assert!(stored(&mut rig).is_empty() && has_card(&mut rig));
    for folder in [BOXES[2], BOXES[0], BOXES[1]] {
        click(&mut rig, folder);
    }
    click(&mut rig, CONFIRM);
    assert_eq!(stored(&mut rig), choice(Path::new(ROOT), &NAMES));
}

#[gpui::test]
fn more_folders_opens_the_settings_page_and_stores_nothing(cx: &mut TestAppContext) {
    let mut rig = ready("launcher-card-more", Presentation::Popover, cx);
    click(&mut rig, MORE);
    assert_eq!(pages(&mut rig), [crate::ID]);
    assert!(stored(&mut rig).is_empty() && has_card(&mut rig));
}

#[gpui::test]
fn more_folders_takes_the_first_click_of_a_row(cx: &mut TestAppContext) {
    let mut rig = ready("launcher-card-more-row", Presentation::Window, cx);
    let center = drawn(&mut rig, MORE).unwrap().center();
    let (x, y) = (center.x.into(), center.y.into());
    for click_count in [2, 3] {
        rig.click_number(click_count, x, y);
        assert!(pages(&mut rig).is_empty(), "elsewhere, {click_count}");
    }
    for click_count in [1, 2, 3] {
        rig.click_number(click_count, x, y);
        assert_eq!(pages(&mut rig), [crate::ID], "{click_count}");
    }
}

#[gpui::test]
fn without_a_known_folder_only_the_text_and_the_way_to_the_settings_are_left(
    cx: &mut TestAppContext,
) {
    let mut rig = ready("launcher-card-unknown", Presentation::Window, cx);
    offer(&mut rig, None);
    resize(&mut rig, 356.0);
    for gone in [TITLE, BOXES[0], CONFIRM] {
        assert!(drawn(&mut rig, gone).is_none(), "{gone}");
    }
    assert!(drawn(&mut rig, TEXT).is_some());
    let height = rig.window.read(|cx| rig.view.read(cx).height());
    let (card, more) = (drawn(&mut rig, CARD), drawn(&mut rig, MORE));
    assert_eq!(card.unwrap().bottom(), px(height));
    assert!(more.unwrap().bottom() < px(height));
    click(&mut rig, MORE);
    assert_eq!(pages(&mut rig), [crate::ID]);
}

#[gpui::test]
fn a_folder_the_setting_cannot_hold_is_not_offered(cx: &mut TestAppContext) {
    let mut rig = Rig::ready("launcher-card-relative", Presentation::Window, cx);
    offer(&mut rig, Some(Path::new("relative")));
    let offered = rig.window.read(|cx| rig.model.read(cx).offered.clone());
    assert!(offered.is_empty(), "{offered:?}");
}

#[gpui::test]
fn the_keyboard_reaches_and_presses_every_control(cx: &mut TestAppContext) {
    let mut rig = ready("launcher-card-keys", Presentation::Window, cx);
    let to_first_box = "tab ".repeat(Filter::ALL.len() + 1);
    rig.keys(&format!("{to_first_box}space tab tab enter tab tab enter"));
    assert_eq!(pages(&mut rig), [crate::ID]);
    assert!(stored(&mut rig).is_empty());
    rig.keys("shift-tab enter");
    let left = choice(Path::new(ROOT), &[NAMES[1]]);
    assert_eq!(stored(&mut rig), left);
    assert!(rig.field_focused(), "not lost with the button");
    assert!(rig.launched().is_empty() && rig.ran().is_empty());
}

#[gpui::test]
fn the_card_fits_in_every_language_width_and_layout(cx: &mut TestAppContext) {
    let locales = i18n::available();
    assert_eq!(locales.len(), 12);
    for shown in [Presentation::Window, Presentation::Centre] {
        let mut rig = ready(&format!("launcher-card-{shown:?}"), shown, cx);
        for (width, locale) in [308.0, 356.0]
            .into_iter()
            .flat_map(|width| locales.iter().map(move |locale| (width, *locale)))
        {
            let why = format!("{shown:?} {width} {locale}");
            rig.window.update(|_, cx| {
                cx.set_global(ShownLocale(locale));
                cx.refresh_windows();
            });
            resize(&mut rig, width);
            let chip_rows = rig.window.read(|cx| rig.view.read(cx).chip_rows);
            match (locale, width) {
                ("ru", 308.0) => assert_eq!(chip_rows, 2, "{why}"),
                ("en", _) => assert_eq!(chip_rows, 1, "{why}"),
                _ => {}
            }
            let height = rig.window.read(|cx| rig.view.read(cx).height());
            let row = rig.window.read(|cx| rig.view.read(cx).card.row());
            let expected = rig.window.update(|window, _| {
                let text = i18n::text_in(locale, "launcher.section.card_text", &[]);
                let size = px(tokens::TEXT_BODY);
                toolcrab_ui::wrapped_lines(&text, size, width - 26.0, window)
            });
            let expected = Row::Card {
                folders: NAMES.len(),
                lines: expected,
            };
            assert_eq!(row, expected, "{why}: in the language of the chips");
            let card = drawn(&mut rig, CARD).expect(&why);
            for chip in Filter::ALL.map(|filter| rig.chip(filter)) {
                assert!(chip.bottom() < card.top(), "{why}: under the chips");
            }
            assert_eq!(card.bottom(), px(height), "{why}");
            assert_eq!((card.left(), card.right()), (px(0.0), px(width)), "{why}");
            let mut above = card.top();
            let parts = [TITLE, TEXT].into_iter().chain(BOXES);
            for part in parts.chain([CONFIRM, MORE]) {
                let place = drawn(&mut rig, part).expect(part);
                assert!(place.top() >= above, "{why}: {part} covers another");
                assert!(
                    place.left() > card.left() && place.right() < card.right(),
                    "{why}: {part}"
                );
                above = place.bottom();
            }
            let title = drawn(&mut rig, TITLE).expect(TITLE);
            let insets = (title.top() - card.top(), card.bottom() - above);
            assert_eq!(insets.0, insets.1, "{why}: the padding is the same");

            // The labels are one line each. The test font is as wide as a wide Latin one; a
            // Japanese character is as wide as it is high.
            for key in ["card_title", "card_confirm", "card_more"] {
                let text = i18n::text_in(locale, &format!("launcher.section.{key}"), &[]);
                let (font, room) = (px(tokens::TEXT_BODY), f32::from(card.size.width) - 48.0);
                let wide = match locale {
                    "ja" => text.chars().count() as f32 * tokens::TEXT_BODY,
                    _ => rig.window.update(|window, _| {
                        line_width(&text, window.text_style().font(), font, window)
                    }),
                };
                assert!(wide <= room, "{why}: {key} is {wide} wide");
            }
        }
    }
}

#[gpui::test]
fn with_an_empty_list_one_click_chooses_the_folders_and_the_refused_ones_are_named(
    cx: &mut TestAppContext,
) {
    let mut rig = FileRig::open("launcher-card-empty", &[("a", "Mail")], false, false, cx);
    let dir = rig.dir.join("home");
    for name in NAMES {
        std::fs::create_dir_all(dir.join(name)).unwrap();
    }
    let refused = NAMES.map(|name| (name, FolderState::PrivacyRefused));
    rig.disk.set(|world| world.unusable = refused.to_vec());
    offer(&mut rig.rig, Some(&dir));
    rig.set(true, &[]);
    rig.rig.reopen();
    resize(&mut rig.rig, 308.0);
    assert_eq!(rig.file_state(), FileState::NoFolders);
    assert!(!has_card(&mut rig.rig), "not for a blank field under All");

    rig.rig.click_chip(Filter::Files);
    for part in [CARD, CONFIRM].into_iter().chain(BOXES) {
        assert!(drawn(&mut rig.rig, part).is_some(), "{part}");
    }
    assert_eq!(rig.rig.line(), None);
    assert!(stored(&mut rig.rig).is_empty());

    click(&mut rig.rig, CONFIRM);
    assert_eq!(stored(&mut rig.rig), choice(&dir, &NAMES));
    rig.apply();
    rig.wait("the refusal", |rig| rig.refused() == NAMES.len());
    assert!(!has_card(&mut rig.rig));
    let text = rig.notice().expect("shown");
    assert!(text.contains(": Desktop, Documents, Downloads. "), "{text}");
    assert!(drawn(&mut rig.rig, "launcher-refused").is_some());
}

#[gpui::test]
fn a_search_switched_off_stays_off_until_the_click_which_reads_the_folders(
    cx: &mut TestAppContext,
) {
    let (mut rig, dir) = with_reports("launcher-card-read", cx);
    write(&mut rig.rig, &[("files", json!(false))]);
    rig.disk.set(|world| world.stuck_walks = NAMES.to_vec());
    let before = calls(&rig);
    rig.apply();
    rig.rig.reopen();
    assert!(stored(&mut rig.rig).is_empty());
    resize(&mut rig.rig, 308.0);
    rig.rig.click_chip(Filter::Files);
    rig.rig.window.simulate_input("report");
    rig.settle_disk();
    assert_eq!(rig.file_state(), FileState::NotSetUp);
    assert!(has_card(&mut rig.rig));
    assert_eq!(calls(&rig), before);

    click(&mut rig.rig, CONFIRM);
    assert_eq!(stored(&mut rig.rig), choice(&dir, &NAMES));
    rig.apply();
    let reading = Some(StateLine::ReadingFolders);
    rig.wait("the reading", |rig| rig.rig.line() == reading);
    assert!(!has_card(&mut rig.rig));
    rig.wait("the look at the folders", |rig| calls(rig) != before);
    rig.disk
        .set(|world| world.stuck_walks = NAMES[1..].to_vec());
    rig.wait_titles(&["Report Desktop.txt"]);
    rig.disk.set(|world| world.stuck_walks.clear());
    rig.wait("the files of all folders, without a letter", |rig| {
        rig.titles().len() == NAMES.len()
    });
}

#[gpui::test]
fn under_all_the_card_is_the_last_row_for_a_text_that_asks_for_files(cx: &mut TestAppContext) {
    let mut rig = FileRig::open("launcher-card-all", &[("a", "Mail")], false, false, cx);
    let dir = rig.dir.join("home");
    offer(&mut rig.rig, Some(&dir));
    rig.set(true, &[]);
    assert_eq!(rig.file_state(), FileState::NoFolders);
    let rows = |rig: &mut FileRig| rig.view(|view| view.rows.keys().to_vec());
    let no_match = Row::State(StateLine::NoMatch(Filter::All));
    let blank = rows(&mut rig);
    assert!(!has_card(&mut rig.rig), "a blank field: {blank:?}");

    rig.rig.window.simulate_input("q");
    rig.wait("one letter", |rig| rows(rig) == [no_match.clone()]);
    rig.rig.keys("backspace");
    for (text, first) in [
        ("mail", Row::Tiles(0..1)),
        ("qqq", no_match.clone()),
        ("pdf report", no_match),
    ] {
        rig.rig.window.simulate_input(text);
        let card = rig.view(|view| view.card.row());
        assert!(matches!(card, Row::Card { folders: 3, lines } if lines > 0));
        rig.wait(text, |rig| rows(rig) == [first.clone(), card.clone()]);
        rig.rig.keys("escape");
        assert_eq!(rows(&mut rig), blank, "after {text}");
    }
}

/// Presses Tab until the control of the card at `place`, counted from its first check box, has the
/// keyboard.
#[track_caller]
fn tab_into_card(rig: &mut Rig, place: usize) {
    let card = rig.window.read(|cx| rig.view.read(cx).card_focus.clone());
    for _ in 0..30 {
        rig.keys("tab");
        let window = &mut rig.window;
        if window.update(|window, cx| card.contains_focused(window, cx)) {
            return rig.keys(&"tab ".repeat(place));
        }
    }
    panic!("Tab does not reach the card");
}

#[gpui::test]
fn escape_in_the_card_under_all_gives_the_field_the_keyboard(cx: &mut TestAppContext) {
    let mut rig = Rig::ready("launcher-card-escape", Presentation::Window, cx);
    offer(&mut rig, Some(Path::new(ROOT)));
    write(&mut rig, &[("files", json!(false))]);
    resize(&mut rig, 308.0);
    for (i, place) in [0, 3, 4].into_iter().enumerate() {
        rig.window.simulate_input("report");
        assert!(has_card(&mut rig), "{place}");
        tab_into_card(&mut rig, place);
        assert!(!rig.field_focused(), "{place}");
        rig.keys("escape");
        assert_eq!(rig.state().0, "", "{place}");
        assert!(!has_card(&mut rig) && rig.field_focused(), "{place}");
        rig.window.simulate_input("z");
        assert_eq!(rig.state().0, "z", "{place}");
        rig.keys("escape");
        assert_eq!(rig.closed.get(), i, "{place}");
        rig.keys("escape");
        assert_eq!(rig.closed.get(), i + 1, "{place}");
    }
    assert!(stored(&mut rig).is_empty() && pages(&mut rig).is_empty());
}

#[gpui::test]
fn a_press_on_the_text_of_the_card_leaves_the_keyboard_in_the_field(cx: &mut TestAppContext) {
    for filter in [Filter::Files, Filter::All] {
        let mut rig = ready("launcher-card-press", Presentation::Window, cx);
        rig.click_chip(filter);
        let mut typed = String::new();
        if filter == Filter::All {
            typed.push_str("report");
            rig.window.simulate_input(&typed);
        }
        for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
            assert!(has_card(&mut rig) && rig.field_focused(), "{filter:?}");
            let at = drawn(&mut rig, TEXT).unwrap().center();
            let none = Modifiers::default();
            rig.window.simulate_mouse_down(at, button, none);
            rig.window.simulate_mouse_up(at, button, none);
            assert!(rig.field_focused(), "{filter:?}, {button:?}");
            rig.window.simulate_input("z");
            typed.push('z');
            assert_eq!(rig.state().0, typed, "{filter:?}, {button:?}");
            if filter == Filter::Files {
                rig.keys("backspace");
                typed.pop();
            }
        }
    }
}

#[gpui::test]
fn the_card_keeps_the_keyboard_when_it_is_scrolled_out_of_view(cx: &mut TestAppContext) {
    let apps: Vec<(&'static str, &'static str)> = ('a'..='z')
        .map(|id| (&*id.to_string().leak(), "Report"))
        .collect();
    let mut files = FileRig::open("launcher-card-scrolled", &apps, false, false, cx);
    offer(&mut files.rig, Some(Path::new(ROOT)));
    write(&mut files.rig, &[("files", json!(false))]);
    files.apply();
    let rig = &mut files.rig;
    rig.window.simulate_resize(size(px(308.0), px(400.0)));
    rig.window.simulate_input("report");
    let scroll = |rig: &mut Rig, to_card: bool| {
        let view = rig.view.clone();
        rig.window.update(|_, cx| {
            view.update(cx, |view, cx| {
                match to_card {
                    true => view.rows.reveal(view.rows.len() - 1),
                    false => view.rows.to_top(),
                }
                cx.notify();
            })
        });
        rig.window.run_until_parked();
    };
    scroll(rig, true);
    tab_into_card(rig, 0);
    for _ in 0..2 {
        scroll(rig, false);
    }
    let card = drawn(rig, CARD);
    assert!(card.is_none_or(|card| card.top() >= px(400.0)), "{card:?}");
    rig.keys("escape");
    assert_eq!(rig.state().0, "");
    assert!(rig.field_focused());
}

#[gpui::test]
fn a_chip_keeps_the_keyboard_when_the_card_goes(cx: &mut TestAppContext) {
    let mut rig = Rig::ready("launcher-card-chip", Presentation::Window, cx);
    offer(&mut rig, Some(Path::new(ROOT)));
    write(&mut rig, &[("files", json!(false))]);
    rig.window.simulate_input("report");
    rig.keys("tab");
    assert!(has_card(&mut rig) && !rig.field_focused());
    rig.keys("escape");
    assert!(!has_card(&mut rig) && !rig.field_focused());
}

#[gpui::test]
fn under_all_a_click_on_the_card_finds_the_file_of_the_typed_text(cx: &mut TestAppContext) {
    let (mut rig, dir) = with_reports("launcher-card-all-click", cx);
    write(&mut rig.rig, &[("files", json!(false))]);
    rig.disk.set(|world| world.stuck_walks = NAMES.to_vec());
    rig.apply();
    resize(&mut rig.rig, 308.0);
    rig.rig.window.simulate_input("report downloads");
    rig.wait("the card", |rig| has_card(&mut rig.rig));
    assert!(stored(&mut rig.rig).is_empty());

    click(&mut rig.rig, CONFIRM);
    assert_eq!(stored(&mut rig.rig), choice(&dir, &NAMES));
    assert!(rig.rig.field_focused());
    rig.apply();
    let reading = Some(StateLine::ReadingFolders);
    rig.wait("the reading", |rig| rig.rig.line() == reading);
    assert!(!has_card(&mut rig.rig));
    rig.disk.set(|world| world.stuck_walks.clear());
    rig.wait_titles(&["Report Downloads.txt"]);
    assert_eq!(rig.view(|view| view.filter), Filter::All);
}

#[gpui::test]
fn the_section_is_as_high_as_its_rows_with_the_card_under_all(cx: &mut TestAppContext) {
    for (shown, width) in [(Presentation::Window, 308.0), (Presentation::Centre, 616.0)] {
        let name = format!("launcher-card-all-height-{width}");
        let mut rig = FileRig::open_as(&name, &[("a", "Mail")], false, false, shown, cx);
        let dir = rig.dir.join("home");
        offer(&mut rig.rig, Some(&dir));
        let (model, layout) = (rig.rig.model.clone(), Layout::of(shown));
        rig.rig.window.simulate_resize(size(px(width), px(900.0)));
        let first = |rig: &mut FileRig| {
            let window = &mut rig.rig.window;
            window.read(|cx| model.read(cx).first_height(layout, width, cx))
        };
        let before = first(&mut rig);
        rig.set(true, &[]);
        assert_eq!(first(&mut rig), before, "{width}");
        assert_eq!(rig.view(|view| view.height()), before, "drawn at {width}");
        for text in ["mail", "qqq", "pdf report"] {
            rig.rig.window.simulate_input(text);
            rig.wait(text, |rig| drawn(&mut rig.rig, CARD).is_some());
            let height = rig.view(|view| view.height());
            let card = drawn(&mut rig.rig, CARD).unwrap();
            assert_eq!(card.bottom(), px(height), "{text} at {width}");
            let more = drawn(&mut rig.rig, MORE).unwrap();
            assert_eq!(card.bottom() - more.bottom(), px(13.0), "{text} at {width}");
            rig.rig.keys("escape");
        }
    }
}

#[gpui::test]
fn under_all_the_card_waits_for_a_folder_to_offer(cx: &mut TestAppContext) {
    for (shown, width) in [(Presentation::Window, 308.0), (Presentation::Centre, 616.0)] {
        let name = format!("launcher-card-all-late-{width}");
        let mut rig = FileRig::open_as(&name, &[("a", "Report")], false, false, shown, cx);
        offer(&mut rig.rig, None);
        rig.set(true, &[]);
        resize(&mut rig.rig, width);
        rig.rig.window.simulate_input("report");
        rig.settle();
        assert_eq!(rig.file_state(), FileState::NoFolders);
        let rows = |rig: &mut FileRig| rig.view(|view| view.rows.keys().to_vec());
        assert_eq!(rows(&mut rig), [Row::Tiles(0..1)], "{width}");
        let before = rig.view(|view| view.height());

        let folders = NAMES.map(|name| {
            let folder = rig.dir.join("home").join(name);
            std::fs::create_dir_all(&folder).unwrap();
            Some(folder)
        });
        let [desktop, documents, downloads] = folders;
        let folders = UserFolders {
            desktop,
            documents,
            downloads,
        };
        let model = rig.rig.model.clone();
        let window = &mut rig.rig.window;
        window.update(|_, cx| crate::ui::card::offer_existing(&model, folders, cx));
        rig.wait("the card", |rig| drawn(&mut rig.rig, CARD).is_some());
        let card = rig.view(|view| view.card.row());
        assert!(matches!(card, Row::Card { folders: 3, .. }), "{card:?}");
        assert_eq!(rows(&mut rig), [Row::Tiles(0..1), card], "{width}");
        let height = rig.view(|view| view.height());
        let card = drawn(&mut rig.rig, CARD).unwrap();
        assert!(height >= before + f32::from(card.size.height), "{width}");
        assert_eq!(card.bottom(), px(height), "{width}");
    }
}

#[gpui::test]
fn under_all_no_card_stands_under_files_that_are_still_listed(cx: &mut TestAppContext) {
    let (mut rig, dir) = with_reports("launcher-card-all-listed", cx);
    let folders = NAMES.map(|name| dir.join(name));
    let folders: Vec<&Path> = folders.iter().map(PathBuf::as_path).collect();
    rig.set(true, &folders);
    rig.settle_disk();
    rig.settle();
    rig.rig.window.simulate_input("report");
    rig.wait("the files", |rig| {
        rig.is_answered(None) && rig.titles().len() == NAMES.len()
    });

    rig.set(true, &[]);
    rig.settle();
    assert_eq!(rig.file_state(), FileState::NoFolders);
    assert_eq!(rig.titles().len(), NAMES.len(), "they stay for now");
    assert!(!has_card(&mut rig.rig));

    rig.rig.window.simulate_input(" d");
    rig.wait("the card", |rig| has_card(&mut rig.rig));
    assert!(rig.titles().is_empty());
}

/// A section whose services run, with a config that says nothing of files; the folders `NAMES`,
/// each with a report, are in the directory given back and offered.
pub(super) fn with_reports(name: &str, cx: &mut TestAppContext) -> (FileRig, PathBuf) {
    let mut rig = FileRig::open(name, &[("a", "Mail")], false, false, cx);
    let dir = rig.dir.join("home");
    for name in NAMES {
        std::fs::create_dir_all(dir.join(name)).unwrap();
        std::fs::write(dir.join(name).join(format!("Report {name}.txt")), "").unwrap();
    }
    offer(&mut rig.rig, Some(&dir));
    write(&mut rig.rig, &[]);
    rig.apply();
    (rig, dir)
}

/// How often the disk was asked for the folders.
fn calls(rig: &FileRig) -> (usize, usize) {
    rig.disk.get(|world| (world.looks, world.plans))
}

#[gpui::test]
fn the_first_opening_chooses_the_offered_folders_and_all_finds_their_files(
    cx: &mut TestAppContext,
) {
    let (mut rig, dir) = with_reports("launcher-card-first", cx);
    rig.settle_disk();
    let before = calls(&rig);
    rig.apply();
    rig.settle_disk();
    assert_eq!(rig.file_state(), FileState::NotSetUp);
    assert!(stored(&mut rig.rig).is_empty(), "nothing before an opening");
    assert_eq!(calls(&rig), before);

    rig.rig.reopen();
    assert_eq!(stored(&mut rig.rig), choice(&dir, &NAMES));
    rig.apply();
    rig.wait("the reading", |rig| rig.file_state() == FileState::Ready);
    assert_eq!(rig.view(|view| view.filter), Filter::All);
    rig.rig.window.simulate_input("report downloads");
    rig.wait_titles(&["Report Downloads.txt"]);

    rig.rig.reopen();
    assert_eq!(stored(&mut rig.rig).len(), 2, "only once");
}

/// The window comes to show the section for an agent, or for the user.
pub(super) fn note_opener(rig: &mut FileRig, by_agent: bool) {
    use toolcrab_ui::opener::{note_shown, run_for_agent};
    rig.rig.window.update(|window, cx| match by_agent {
        true => run_for_agent(cx, |cx| note_shown(window, cx)),
        false => note_shown(window, cx),
    });
    rig.rig.window.run_until_parked();
}

#[gpui::test]
fn an_opening_by_an_agent_chooses_nothing_and_the_next_by_the_user_does(cx: &mut TestAppContext) {
    let (mut rig, dir) = with_reports("launcher-card-agent", cx);
    resize(&mut rig.rig, 308.0);
    rig.settle_disk();
    let before = calls(&rig);
    note_opener(&mut rig, true);
    for _ in 0..2 {
        rig.rig.reopen();
        rig.apply();
        rig.settle_disk();
        assert!(stored(&mut rig.rig).is_empty());
        assert_eq!(calls(&rig), before, "no folder is read");
        assert_eq!(rig.file_state(), FileState::NotSetUp);
    }
    rig.rig.click_chip(Filter::Files);
    assert!(has_card(&mut rig.rig));
    assert!(stored(&mut rig.rig).is_empty());

    note_opener(&mut rig, false);
    rig.rig.reopen();
    assert_eq!(stored(&mut rig.rig), choice(&dir, &NAMES));
    rig.apply();
    rig.wait("the reading", |rig| rig.file_state() == FileState::Ready);
}

#[gpui::test]
fn a_section_left_open_by_an_agent_chooses_once_the_user_asks_for_it(cx: &mut TestAppContext) {
    let (mut rig, dir) = with_reports("launcher-card-agent-left", cx);
    note_opener(&mut rig, true);
    rig.rig.reopen();
    assert!(stored(&mut rig.rig).is_empty());
    note_opener(&mut rig, false);
    assert_eq!(stored(&mut rig.rig), choice(&dir, &NAMES));
}

#[gpui::test]
fn an_opening_leaves_what_the_user_wrote_and_an_unread_config(cx: &mut TestAppContext) {
    let (mut rig, dir) = with_reports("launcher-card-written", cx);
    let docs = json!([dir.join("docs")]);
    let written: [&[(&str, Value)]; 4] = [
        &[("files", json!(true)), ("folders", json!([]))],
        &[("files", json!(false)), ("folders", docs)],
        &[("files", json!(false))],
        &[("folders", json!("/one path"))],
    ];
    for values in written {
        write(&mut rig.rig, values);
        rig.rig.reopen();
        assert!(stored(&mut rig.rig).is_empty(), "{values:?}");
    }
    write(&mut rig.rig, &[]);
    let set_unread = |rig: &mut FileRig, unread: fn(&App) -> bool| {
        let window = &mut rig.rig.window;
        window.update(|_, cx| cx.global_mut::<Host>().config_unread = unread);
    };
    set_unread(&mut rig, |_| true);
    rig.rig.reopen();
    assert!(stored(&mut rig.rig).is_empty(), "the config is not known");
    set_unread(&mut rig, |_| false);
    rig.rig.reopen();
    assert_eq!(stored(&mut rig.rig), choice(&dir, &NAMES));
}

#[gpui::test]
fn an_opening_with_nothing_offered_stores_nothing_and_a_later_one_tries_again(
    cx: &mut TestAppContext,
) {
    let (mut rig, dir) = with_reports("launcher-card-nothing", cx);
    offer(&mut rig.rig, None);
    rig.rig.reopen();
    assert!(stored(&mut rig.rig).is_empty());
    assert_eq!(rig.file_state(), FileState::NotSetUp);
    rig.rig.click_chip(Filter::Files);
    assert!(has_card(&mut rig.rig));
    offer(&mut rig.rig, Some(&dir));
    rig.rig.reopen();
    assert_eq!(stored(&mut rig.rig), choice(&dir, &NAMES));
}

#[gpui::test]
fn a_system_folder_that_is_not_there_is_neither_stored_nor_offered(cx: &mut TestAppContext) {
    let (mut rig, dir) = with_reports("launcher-card-missing", cx);
    let offer_again = |rig: &mut FileRig| {
        let folders = UserFolders {
            desktop: Some(dir.join(NAMES[0])),
            documents: Some(dir.join(NAMES[1])),
            downloads: Some(dir.join(NAMES[2])),
        };
        let model = rig.rig.model.clone();
        let window = &mut rig.rig.window;
        window.update(|_, cx| crate::ui::card::offer_existing(&model, folders, cx));
        window.run_until_parked();
    };
    std::fs::remove_dir_all(dir.join(NAMES[1])).unwrap();
    rig.settle_disk();
    let before = calls(&rig);
    offer_again(&mut rig);
    rig.settle_disk();
    assert_eq!(calls(&rig), before, "the file search is not asked");
    let two = choice(&dir, &[NAMES[0], NAMES[2]]);

    write(&mut rig.rig, &[("files", json!(false))]);
    rig.rig.reopen();
    resize(&mut rig.rig, 308.0);
    rig.rig.click_chip(Filter::Files);
    assert!(drawn(&mut rig.rig, BOXES[1]).is_some() && drawn(&mut rig.rig, BOXES[2]).is_none());
    assert!(stored(&mut rig.rig).is_empty());

    write(&mut rig.rig, &[]);
    rig.rig.reopen();
    assert_eq!(stored(&mut rig.rig), two);

    for name in [NAMES[0], NAMES[2]] {
        std::fs::remove_dir_all(dir.join(name)).unwrap();
    }
    write(&mut rig.rig, &[]);
    offer_again(&mut rig);
    rig.rig.reopen();
    assert_eq!(stored(&mut rig.rig), two, "nothing more");
    assert_eq!(rig.file_state(), FileState::NotSetUp);
    std::fs::create_dir_all(dir.join(NAMES[0])).unwrap();
    offer_again(&mut rig);
    rig.rig.reopen();
    let stored = stored(&mut rig.rig);
    assert_eq!(stored[two.len()..], choice(&dir, &NAMES[..1]));
}
