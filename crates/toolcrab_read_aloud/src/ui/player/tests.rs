use std::cell::RefCell;

use toolcrab_core::Settings;
use toolcrab_fetch::set::ModelState;
use toolcrab_tts::models::Q8;
use toolcrab_ui::panel::Claims;

use super::*;
use crate::service::State;

fn status(reading: bool, paused: bool) -> Status {
    Status {
        state: State::Ready,
        set: &Q8,
        model: ModelState::Ready,
        delete_failure: None,
        reading,
        paused,
        no_room: None,
    }
}

fn at(text: &str) -> ReadPlace {
    ReadPlace {
        unit: 3,
        units: 9,
        text: text.into(),
        language: "ru",
    }
}

#[test]
fn the_bar_shows_from_the_accepted_reading_to_its_end() {
    let place = at("Первое предложение.");
    assert_eq!(bar(None, None), None, "the service does not run");
    assert_eq!(bar(Some(&status(false, false)), None), None, "no reading");
    assert_eq!(
        bar(Some(&status(false, false)), Some(&place)),
        None,
        "ended, a place not yet cleared"
    );
    assert_eq!(
        bar(Some(&status(true, false)), None),
        Some(Bar {
            language: None,
            line: Line::Preparing,
            paused: false,
        }),
        "accepted, nothing heard yet"
    );
    assert_eq!(
        bar(Some(&status(true, false)), Some(&place)),
        Some(Bar {
            language: Some("ru"),
            line: Line::Text("Первое предложение.".into()),
            paused: false,
        })
    );
    let paused = bar(Some(&status(true, true)), Some(&place)).unwrap();
    assert!(paused.paused, "paused stays up");
    assert!(
        bar(Some(&status(true, true)), None).unwrap().paused,
        "paused while preparing"
    );
}

#[test]
fn the_text_is_one_line_of_words_cut_after_the_most_characters() {
    assert_eq!(shown_text(""), "", "empty unit");
    assert_eq!(shown_text("  \n\t "), "", "only white space");
    assert_eq!(shown_text("Да."), "Да.", "very short");
    assert_eq!(shown_text(" One.\n\nTwo  words.\t"), "One. Two words.");
    let exact = "я".repeat(MAX_CHARS);
    assert_eq!(shown_text(&exact), exact, "exactly the most: not cut");
    let long = "я".repeat(MAX_CHARS + 1);
    let cut = shown_text(&long);
    assert_eq!(
        cut.chars().count(),
        MAX_CHARS + 1,
        "the most and the ellipsis"
    );
    assert!(cut.ends_with("я…"), "cut on a character, not a byte");
}

#[test]
fn each_button_runs_its_command_and_pause_follows_the_state() {
    for paused in [false, true] {
        assert_eq!(click(Control::Stop, paused), Some(Click::Run(STOP)));
        assert_eq!(click(Control::Previous, paused), Some(Click::Run(PREVIOUS)));
        assert_eq!(click(Control::Repeat, paused), Some(Click::Run(REPEAT)));
        assert_eq!(click(Control::Speed, paused), None, "it opens its menu");
    }
    assert_eq!(click(Control::Pause, false), Some(Click::Run(PAUSE)));
    assert_eq!(click(Control::Pause, true), Some(Click::Run(RESUME)));
    assert_eq!(label(Control::Pause, false, 100, "en"), "Pause");
    assert_eq!(label(Control::Pause, true, 100, "en"), "Resume");
    assert_eq!(label(Control::Pause, true, 100, "ru"), "Продолжить");
}

#[test]
fn stop_and_speed_say_the_words_the_dictation_panel_and_the_settings_say() {
    for locale in ["en", "ru", "de", "ja", "tr", "uk"] {
        assert_eq!(
            label(Control::Stop, false, 100, locale),
            toolcrab_ui::i18n::text_in(locale, key!("dictation.panel.stop"), &[]),
            "{locale}"
        );
    }
    assert_eq!(label(Control::Stop, false, 100, "en"), "Stop");
    assert_eq!(label(Control::Speed, false, 125, "en"), "Speed 1.25×");
    assert_eq!(label(Control::Speed, false, 50, "ru"), "Скорость 0.5×");
    assert_eq!(label(Control::Speed, false, 200, "ja"), "速さ 2×");
}

#[test]
fn pause_and_stop_stay_at_the_right_edge_with_stop_last() {
    let fixed = &Control::ALL[Control::ALL.len() - Control::FIXED..];
    assert_eq!(fixed, [Control::Pause, Control::Stop]);
    for control in [Control::Previous, Control::Repeat, Control::Speed] {
        assert!(!fixed.contains(&control), "{control:?} sits on the left");
    }
}

#[test]
fn the_player_takes_the_place_from_a_review_and_yields_to_a_recording() {
    let mut claims = Claims::default();
    claims.set(Occupant::Dictation, Some(Firmness::Yields));
    claims.set(Occupant::Player, Some(FIRMNESS));
    assert_eq!(claims.holder(), Some(Occupant::Player));
    claims.set(Occupant::Player, None);
    assert_eq!(
        claims.holder(),
        Some(Occupant::Dictation),
        "the review is back"
    );
    claims.set(Occupant::Player, Some(FIRMNESS));
    claims.set(Occupant::Dictation, Some(Firmness::Takes));
    assert_eq!(
        claims.holder(),
        Some(Occupant::Dictation),
        "a recording owns it"
    );
}

#[gpui::test]
fn a_move_of_the_place_notifies_only_the_player(cx: &mut gpui::TestAppContext) {
    use std::sync::Arc;
    let shared = Arc::new(crate::Shared::default());
    let model = cx.update(|cx| ReadAloudModel::new(shared.clone(), cx));
    let place = cx.update(|cx| model.read(cx).place.clone());
    let heard: std::rc::Rc<RefCell<(u32, u32)>> = Default::default();
    cx.update(|cx| {
        let status = heard.clone();
        cx.observe(&model, move |_, _| status.borrow_mut().0 += 1)
            .detach();
        let moved = heard.clone();
        cx.observe(&place, move |_, _| moved.borrow_mut().1 += 1)
            .detach();
    });
    *crate::lock(&shared.model) = Some(Arc::new(crate::tests::ReadsSeven::default()));
    shared.notify();
    cx.run_until_parked();
    assert_eq!(
        *heard.borrow(),
        (0, 1),
        "the place moved, the status did not"
    );
    assert!(cx.update(|cx| place.read(cx).place.is_some()));
    shared.notify();
    cx.run_until_parked();
    assert_eq!(*heard.borrow(), (0, 1), "nothing changed: nobody notified");
}

thread_local! {
    static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

struct NoSettings(Settings);

impl Global for NoSettings {}

fn test_host() -> host::Host {
    host::Host {
        settings: |cx| &cx.global::<NoSettings>().0,
        log_problems: |_, _, _| {},
        update: |_, _| {},
        store: |name, value, _| LOG.with(|log| log.borrow_mut().push(format!("{name}={value}"))),
        dispatch: |command, _| {
            LOG.with(|log| log.borrow_mut().push(command.name));
            true
        },
        leaves_panels: |_| false,
        is_running: |_, _| true,
        show_tool: |_, _| {},
        show_settings: |_, _| {},
        close_panels: |_| {},
        config_path: |_| None,
        loaded_at_start: |_| true,
        config_unread: |_| false,
        expected_width: |_, _| 0.0,
        rebind_hotkeys: |_| {},
    }
}

#[gpui::test]
fn a_click_runs_the_command_or_stores_the_speed(cx: &mut gpui::TestAppContext) {
    LOG.with(|log| log.borrow_mut().clear());
    cx.update(|cx| {
        cx.set_global(test_host());
        cx.set_global(NoSettings(Settings::default()));
        run(click(Control::Pause, true).unwrap(), cx);
        run(Click::Speed(SPEEDS[0]), cx);
    });
    assert_eq!(
        LOG.with(|log| log.borrow().clone()),
        [RESUME.to_string(), "read_aloud.speed_percent=50".into()]
    );
}
