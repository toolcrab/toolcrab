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
        assert_eq!(click(Control::Stop, paused, 100), Click::Run(STOP));
        assert_eq!(click(Control::Previous, paused, 100), Click::Run(PREVIOUS));
        assert_eq!(click(Control::Repeat, paused, 100), Click::Run(REPEAT));
    }
    assert_eq!(click(Control::Pause, false, 100), Click::Run(PAUSE));
    assert_eq!(click(Control::Pause, true, 100), Click::Run(RESUME));
    assert_eq!(label(Control::Pause, false, 100, "en"), "Pause");
    assert_eq!(label(Control::Pause, true, 100, "en"), "Resume");
    assert_eq!(label(Control::Pause, true, 100, "ru"), "Продолжить");
    assert_eq!(label(Control::Stop, false, 100, "en"), "Stop reading");
    assert_eq!(label(Control::Speed, false, 125, "en"), "Speed 1.25×");
}

#[test]
fn the_buttons_run_left_to_right_with_speed_last_and_no_next() {
    assert_eq!(
        Control::ALL,
        [
            Control::Stop,
            Control::Pause,
            Control::Previous,
            Control::Repeat,
            Control::Speed
        ]
    );
}

#[test]
fn the_speed_button_steps_through_the_offered_speeds_and_wraps() {
    assert_eq!(click(Control::Speed, false, 100), Click::Speed(125));
    assert_eq!(next_speed(SPEEDS[0]), SPEEDS[1], "from the first");
    assert_eq!(next_speed(175), 200);
    assert_eq!(
        next_speed(*SPEEDS.last().unwrap()),
        SPEEDS[0],
        "the last wraps"
    );
    assert_eq!(next_speed(110), 125, "between two: the next one up");
    assert_eq!(next_speed(10), SPEEDS[0], "below all");
    assert_eq!(next_speed(500), SPEEDS[0], "above all");
    let mut speed = SPEEDS[0];
    for _ in SPEEDS {
        speed = next_speed(speed);
    }
    assert_eq!(speed, SPEEDS[0], "every speed once, then round");
}

#[test]
fn the_player_takes_the_place_from_a_review_and_yields_to_a_recording() {
    let mut claims = Claims::default();
    claims.set(Occupant::Dictation, Some(Firmness::Yields));
    claims.set(Occupant::Player, Some(Firmness::Holds));
    assert_eq!(claims.holder(), Some(Occupant::Player));
    claims.set(Occupant::Player, None);
    assert_eq!(
        claims.holder(),
        Some(Occupant::Dictation),
        "the review is back"
    );
    claims.set(Occupant::Player, Some(Firmness::Holds));
    claims.set(Occupant::Dictation, Some(Firmness::Takes));
    assert_eq!(
        claims.holder(),
        Some(Occupant::Dictation),
        "a recording owns it"
    );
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
        run(click(Control::Pause, true, 100), cx);
        run(click(Control::Speed, false, 200), cx);
    });
    assert_eq!(
        LOG.with(|log| log.borrow().clone()),
        [RESUME.to_string(), "read_aloud.speed_percent=50".into()]
    );
}
