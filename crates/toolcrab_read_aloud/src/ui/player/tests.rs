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
        heard: true,
    }
}

fn unheard(unit: usize, units: usize) -> ReadPlace {
    ReadPlace {
        unit,
        units,
        text: "Ещё не звучит.".into(),
        language: "ru",
        heard: false,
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
            at: None,
            paused: false,
        }),
        "accepted, nothing heard yet"
    );
    assert_eq!(
        bar(Some(&status(true, false)), Some(&place)),
        Some(Bar {
            language: Some("ru"),
            line: Line::Text("Первое предложение.".into()),
            at: Some(At { unit: 3, units: 9 }),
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
fn the_bar_prepares_until_the_speech_is_heard_then_shows_the_unit_in_place() {
    let reading = status(true, false);
    for (unit, units) in [(0, 1), (0, 9), (4, 9), (8, 9)] {
        let waiting = bar(Some(&reading), Some(&unheard(unit, units))).unwrap();
        assert_eq!(waiting.line, Line::Preparing, "unit {unit} of {units}");
        assert_eq!(waiting.at, Some(At { unit, units }), "the place line stays");
        assert_eq!(waiting.language, Some("ru"));
        let heard = ReadPlace {
            heard: true,
            ..unheard(unit, units)
        };
        let speaking = bar(Some(&reading), Some(&heard)).unwrap();
        assert_eq!(speaking.line, Line::Text("Ещё не звучит.".into()));
        assert_eq!(
            (speaking.at, speaking.language),
            (waiting.at, waiting.language),
            "only the line changes"
        );
    }
    assert_eq!(
        bar(Some(&status(true, true)), Some(&unheard(4, 9)))
            .unwrap()
            .line,
        Line::Text("Ещё не звучит.".into()),
        "paused: no sound is awaited, the unit it resumes at shows"
    );
    assert_eq!(
        bar(Some(&status(false, false)), Some(&unheard(0, 9))),
        None,
        "stopped while preparing: the bar goes"
    );
}

#[test]
fn stop_and_pause_work_while_preparing() {
    let preparing = bar(Some(&status(true, false)), None).unwrap();
    assert_eq!(
        click(Control::Stop, preparing.paused),
        Some(Click::Run(STOP))
    );
    assert_eq!(
        click(Control::Pause, preparing.paused),
        Some(Click::Run(PAUSE))
    );
    assert_eq!(
        bar(Some(&status(false, false)), None),
        None,
        "the stop ends it"
    );
}

#[test]
fn the_preparing_line_says_so_in_every_language() {
    let english = toolcrab_ui::i18n::text_in("en", key!("read_aloud.player.preparing"), &[]);
    assert_eq!(english, "Preparing speech…");
    for language in toolcrab_ui::i18n::LANGUAGES {
        let text =
            toolcrab_ui::i18n::text_in(language.code, key!("read_aloud.player.preparing"), &[]);
        assert!(
            !text.is_empty() && text != "read_aloud.player.preparing",
            "{}",
            language.code
        );
        assert!(
            language.code == "en" || text != english,
            "{}",
            language.code
        );
    }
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
            let entry = if command.args == serde_json::json!({}) {
                command.name
            } else {
                format!("{} {}", command.name, command.args)
            };
            LOG.with(|log| log.borrow_mut().push(entry));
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

#[test]
fn a_click_on_the_line_goes_to_the_unit_under_it() {
    let nine = At { unit: 4, units: 9 };
    assert_eq!(nine.unit_at(0.0, 90.0), Some(0), "the first pixel");
    assert_eq!(nine.unit_at(89.99, 90.0), Some(8), "the last pixel");
    assert_eq!(nine.unit_at(90.0, 90.0), Some(8), "the right edge itself");
    assert_eq!(nine.unit_at(9.99, 90.0), Some(0), "just before a border");
    assert_eq!(nine.unit_at(10.0, 90.0), Some(1), "exactly on a border");
    assert_eq!(nine.unit_at(45.0, 90.0), Some(4), "the middle");
    assert_eq!(nine.unit_at(-5.0, 90.0), Some(0), "left of the line");
    assert_eq!(nine.unit_at(500.0, 90.0), Some(8), "right of the line");
    assert_eq!(nine.unit_at(f32::NAN, 90.0), None);
    assert_eq!(nine.unit_at(10.0, 0.0), None, "not laid out");
    assert_eq!(nine.unit_at(10.0, f32::NAN), None);
    assert_eq!(
        At { unit: 0, units: 0 }.unit_at(10.0, 90.0),
        None,
        "no units"
    );
    let one = At { unit: 0, units: 1 };
    for x in [0.0, 50.0, 99.0, 200.0] {
        assert_eq!(one.unit_at(x, 100.0), Some(0), "one unit: a repeat at {x}");
    }
    let two = At { unit: 0, units: 2 };
    assert_eq!(two.unit_at(49.9, 100.0), Some(0));
    assert_eq!(two.unit_at(50.0, 100.0), Some(1), "the border of two");
    assert_eq!(two.unit_at(99.9, 100.0), Some(1));
    let many = At {
        unit: 0,
        units: 500,
    };
    assert_eq!(many.unit_at(0.0, 300.0), Some(0));
    assert_eq!(
        many.unit_at(0.6, 300.0),
        Some(1),
        "a border on a narrow line"
    );
    assert_eq!(many.unit_at(150.0, 300.0), Some(250));
    assert_eq!(many.unit_at(299.9, 300.0), Some(499));
    assert_eq!(many.unit_at(300.0, 300.0), Some(499));
}

#[test]
fn the_line_is_filled_up_to_and_with_the_current_unit() {
    let nine = |unit| At { unit, units: 9 };
    assert_eq!(nine(0).filled(), 1.0 / 9.0, "the first unit is filled");
    assert_eq!(nine(4).filled(), 5.0 / 9.0);
    assert_eq!(nine(8).filled(), 1.0, "the last fills the line");
    assert_eq!(nine(20).filled(), 1.0, "past the end stays full");
    assert_eq!(At { unit: 0, units: 1 }.filled(), 1.0, "one unit: full");
    assert_eq!(At { unit: 0, units: 0 }.filled(), 0.0, "no units: empty");
}

#[test]
fn the_counter_counts_from_one() {
    let nine = |unit| At { unit, units: 9 };
    assert_eq!(nine(0).counter(), "1 / 9");
    assert_eq!(nine(4).counter(), "5 / 9");
    assert_eq!(nine(8).counter(), "9 / 9");
    assert_eq!(At { unit: 0, units: 1 }.counter(), "1 / 1");
    assert_eq!(
        At {
            unit: 499,
            units: 500
        }
        .counter(),
        "500 / 500"
    );
}

#[test]
fn segments_while_each_is_wide_enough_else_one_line() {
    let one = At { unit: 0, units: 1 };
    assert!(one.segmented(16.0), "one unit, exactly the narrowest");
    assert!(!one.segmented(15.9));
    assert!(At { unit: 0, units: 2 }.segmented(520.0));
    assert!(
        At { unit: 0, units: 32 }.segmented(520.0),
        "32 × 16 = 512 fit"
    );
    assert!(
        !At { unit: 0, units: 33 }.segmented(520.0),
        "33 × 16 = 528 do not"
    );
    assert!(
        !At {
            unit: 0,
            units: 500
        }
        .segmented(520.0)
    );
    assert!(!At { unit: 0, units: 0 }.segmented(520.0), "no units");
    assert!(!one.segmented(0.0), "not laid out yet: one line");
}

#[gpui::test]
fn a_seek_runs_the_seek_command_with_the_unit_as_the_user(cx: &mut gpui::TestAppContext) {
    LOG.with(|log| log.borrow_mut().clear());
    cx.update(|cx| {
        cx.set_global(test_host());
        cx.set_global(NoSettings(Settings::default()));
        for unit in [0, 4, 8] {
            run(Click::Seek(unit), cx);
        }
    });
    assert_eq!(
        LOG.with(|log| log.borrow().clone()),
        [
            format!(r#"{SEEK} {{"unit":0}}"#),
            format!(r#"{SEEK} {{"unit":4}}"#),
            format!(r#"{SEEK} {{"unit":8}}"#),
        ]
    );
}
