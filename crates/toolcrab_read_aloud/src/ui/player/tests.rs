use std::cell::RefCell;

use toolcrab_core::Settings;
use toolcrab_fetch::set::ModelState;
use toolcrab_tts::models::Q8;
use toolcrab_ui::panel::Claims;
use toolcrab_ui::testing::{TestSettings, quiet_host};

use super::*;
use crate::service::State;
use crate::tests::click_at;

fn status(reading: bool, paused: bool) -> Status {
    Status {
        state: State::Ready,
        set: &Q8,
        model: ModelState::Ready,
        delete_failure: None,
        reading,
        paused,
        sample: None,
        reading_number: reading.then_some(1),
        no_room: None,
    }
}

/// Units of `texts`, a paragraph ending after each one marked `true`.
fn units(texts: &[(&str, bool)]) -> Arc<[UnitText]> {
    texts
        .iter()
        .map(|&(text, paragraph_end)| UnitText {
            text: text.into(),
            language: "ru",
            paragraph_end,
            kind: BlockKind::Text,
            marker: String::new(),
        })
        .collect()
}

/// A unit of a block of `kind` with `marker`, ending a paragraph when `paragraph_end`.
fn shaped(text: &str, paragraph_end: bool, kind: BlockKind, marker: &str) -> UnitText {
    UnitText {
        text: text.into(),
        language: "en",
        paragraph_end,
        kind,
        marker: marker.into(),
    }
}

fn nine() -> Arc<[UnitText]> {
    units(&[("Ещё не звучит.", true); 9])
}

fn at(texts: Arc<[UnitText]>) -> ReadPlace {
    ReadPlace {
        reading: 1,
        unit: 3,
        units: texts.len(),
        texts,
        heard: true,
        stalled: false,
    }
}

fn unheard(unit: usize, units: usize) -> ReadPlace {
    ReadPlace {
        reading: 1,
        unit,
        units,
        texts: nine(),
        heard: false,
        stalled: false,
    }
}

#[test]
fn the_bar_shows_from_the_accepted_reading_to_its_end() {
    let place = at(nine());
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
            texts: Arc::default(),
            spoken: None,
            preparing: true,
            at: None,
            paused: false,
            ended: false,
        }),
        "accepted, nothing heard yet"
    );
    assert_eq!(
        bar(Some(&status(true, false)), Some(&place)),
        Some(Bar {
            language: Some("ru"),
            texts: place.texts.clone(),
            spoken: Some(3),
            preparing: false,
            at: Some(At { unit: 3, units: 9 }),
            paused: false,
            ended: false,
        })
    );
    let paused = bar(Some(&status(true, true)), Some(&place)).unwrap();
    assert!(paused.paused, "paused stays up");
    assert_eq!(paused.spoken, Some(3), "paused: the mark stays");
    let preparing = bar(Some(&status(true, true)), None).unwrap();
    assert!(preparing.paused, "paused while preparing");
    assert_eq!(preparing.spoken, None, "no text yet: nothing marked");
}

#[test]
fn the_bar_prepares_until_the_speech_is_heard_then_shows_the_unit_in_place() {
    let reading = status(true, false);
    for (unit, units) in [(0, 1), (0, 9), (4, 9), (8, 9)] {
        let waiting = bar(Some(&reading), Some(&unheard(unit, units))).unwrap();
        assert_eq!(waiting.spoken, None, "unit {unit} of {units}");
        assert_eq!(waiting.at, Some(At { unit, units }), "the place line stays");
        assert_eq!(waiting.language, Some("ru"));
        assert_eq!(waiting.texts.len(), 9, "the text shows while preparing");
        let heard = ReadPlace {
            heard: true,
            ..unheard(unit, units)
        };
        let speaking = bar(Some(&reading), Some(&heard)).unwrap();
        assert_eq!(speaking.spoken, Some(unit));
        assert_eq!(
            (speaking.at, speaking.language, &speaking.texts),
            (waiting.at, waiting.language, &waiting.texts),
            "only the mark changes"
        );
    }
    assert_eq!(
        bar(Some(&status(true, true)), Some(&unheard(4, 9)))
            .unwrap()
            .spoken,
        Some(4),
        "paused: no sound is awaited, the unit it resumes at is marked"
    );
    let seeking = ReadPlace {
        unit: 7,
        ..unheard(2, 9)
    };
    assert_eq!(
        bar(Some(&reading), Some(&seeking)).unwrap().spoken,
        None,
        "a seek waits for its unit's sound: neither the old nor the new unit is marked"
    );
    assert_eq!(
        bar(Some(&status(false, false)), Some(&unheard(0, 9))),
        None,
        "stopped while preparing: the bar goes"
    );
}

#[test]
fn a_stall_prepares_again_with_the_last_unit_heard_marked() {
    let reading = status(true, false);
    for (unit, units) in [(0, 1), (0, 9), (4, 9), (8, 9)] {
        let stalled = ReadPlace {
            stalled: true,
            ..unheard(unit, units)
        };
        let bar_now = bar(Some(&reading), Some(&stalled)).unwrap();
        assert_eq!(bar_now.spoken, Some(unit), "unit {unit} of {units}");
        assert!(bar_now.preparing);
        assert_eq!(bar_now.at, Some(At { unit, units }));
        let heard = ReadPlace {
            unit: (unit + 1).min(units - 1),
            heard: true,
            ..unheard(unit, units)
        };
        let speaking = bar(Some(&reading), Some(&heard)).unwrap();
        assert_eq!(speaking.spoken, Some(heard.unit));
        assert!(!speaking.preparing);
    }
    let stalled = ReadPlace {
        stalled: true,
        ..unheard(4, 9)
    };
    let paused = bar(Some(&status(true, true)), Some(&stalled)).unwrap();
    assert_eq!((paused.spoken, paused.preparing), (Some(4), false));
    let waiting = bar(Some(&reading), Some(&unheard(4, 9))).unwrap();
    assert_eq!((waiting.spoken, waiting.preparing), (None, true));
    assert_eq!(
        bar(Some(&status(false, false)), Some(&stalled)),
        None,
        "stopped"
    );
}

#[test]
fn stop_and_pause_work_while_preparing() {
    let preparing = bar(Some(&status(true, false)), None).unwrap();
    assert_eq!(
        click(Control::Stop, preparing.paused, false),
        Some(Click::Run(STOP))
    );
    assert_eq!(
        click(Control::Pause, preparing.paused, false),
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

/// The text of each unit as the flow shows it, by `locate`.
fn located(flow: &Flow, units: usize) -> Vec<Option<(usize, &str)>> {
    (0..units)
        .map(|unit| {
            flow.locate(unit).map(|(paragraph, range)| {
                (paragraph, &flow.paragraphs[paragraph].text.as_ref()[range])
            })
        })
        .collect()
}

#[test]
fn the_flow_keeps_paragraphs_apart_and_each_unit_in_its_words() {
    assert_eq!(Flow::new(&[]), Flow::default(), "no units");
    let one = Flow::new(&units(&[(" Да. ", true)]));
    assert_eq!(
        located(&one, 2),
        [Some((0, "Да.")), None],
        "one unit, past it"
    );
    let texts = units(&[
        ("Первое\n  предложение.", false),
        ("Второе 🙂 тут.", true),
        ("   \n\t ", false),
        ("Third\tone.", false),
        ("", false),
        ("Last.", false),
    ]);
    let flow = Flow::new(&texts);
    assert_eq!(flow.paragraphs.len(), 2, "a last unit closes its paragraph");
    assert_eq!(
        flow.paragraphs[0].text,
        "Первое предложение. Второе 🙂 тут."
    );
    assert_eq!(
        flow.paragraphs[1].text, "Third one. Last.",
        "no doubled space"
    );
    assert_eq!((flow.paragraphs[0].first, flow.paragraphs[1].first), (0, 2));
    assert_eq!(
        located(&flow, 7),
        [
            Some((0, "Первое предложение.")),
            Some((0, "Второе 🙂 тут.")),
            Some((1, "")),
            Some((1, "Third one.")),
            Some((1, "")),
            Some((1, "Last.")),
            None,
        ],
        "white space only: an empty mark; multi-byte text on character bounds"
    );
}

#[test]
fn a_click_on_a_unit_of_a_paragraph_goes_to_that_unit() {
    let flow = Flow::new(&units(&[
        ("A.", false),
        ("B.", true),
        ("C.", true),
        ("D.", false),
        ("E.", true),
    ]));
    assert_eq!(flow.unit_at(0, 0), Some(0), "the first");
    assert_eq!(flow.unit_at(0, 1), Some(1));
    assert_eq!(flow.unit_at(1, 0), Some(2), "a paragraph of one unit");
    assert_eq!(flow.unit_at(2, 1), Some(4), "the last");
    assert_eq!(flow.unit_at(2, 2), None, "past the paragraph's units");
    assert_eq!(flow.unit_at(3, 0), None, "past the paragraphs");
    for unit in 0..5 {
        let (paragraph, range) = flow.locate(unit).unwrap();
        let index = flow.paragraphs[paragraph]
            .ranges
            .iter()
            .position(|other| *other == range)
            .unwrap();
        assert_eq!(flow.unit_at(paragraph, index), Some(unit), "round trip");
    }
}

#[test]
fn each_paragraph_is_drawn_as_its_block_and_units_stay_found_across_kinds() {
    let texts = [
        shaped("Getting started", true, BlockKind::Heading, ""),
        shaped("Pick a mug.", false, BlockKind::Text, ""),
        shaped("Fill it.", true, BlockKind::Text, ""),
        shaped("Boil the water first,", false, BlockKind::ListItem, "1."),
        shaped("then pour it.", true, BlockKind::ListItem, ""),
        shaped("Wait", true, BlockKind::ListItem, "•"),
        shaped("Enjoy.", true, BlockKind::Text, ""),
    ];
    let flow = Flow::new(&texts);
    let drawn: Vec<_> = (flow.paragraphs.iter())
        .map(|paragraph| {
            (
                paragraph.kind,
                paragraph.marker.as_ref(),
                paragraph.text.as_ref(),
                paragraph.first,
            )
        })
        .collect();
    assert_eq!(
        drawn,
        [
            (BlockKind::Heading, "", "Getting started", 0),
            (BlockKind::Text, "", "Pick a mug. Fill it.", 1),
            (
                BlockKind::ListItem,
                "1.",
                "Boil the water first, then pour it.",
                3
            ),
            (BlockKind::ListItem, "•", "Wait", 5),
            (BlockKind::Text, "", "Enjoy.", 6),
        ],
        "the marker is drawn apart, never in the marked text"
    );
    assert_eq!(
        located(&flow, 8),
        [
            Some((0, "Getting started")),
            Some((1, "Pick a mug.")),
            Some((1, "Fill it.")),
            Some((2, "Boil the water first,")),
            Some((2, "then pour it.")),
            Some((3, "Wait")),
            Some((4, "Enjoy.")),
            None,
        ]
    );
    assert_eq!(flow.unit_at(0, 0), Some(0), "the heading");
    assert_eq!(flow.unit_at(2, 1), Some(4), "a list item's second unit");
    assert_eq!(flow.unit_at(3, 0), Some(5), "a one-unit list item");
    assert_eq!(flow.unit_at(3, 1), None, "past the item's units");
}

#[test]
fn the_text_scrolls_the_marked_line_a_third_down_within_its_length() {
    let (view, max) = (132.0, 600.0);
    assert_eq!(
        scroll_offset(0.0, view, max),
        0.0,
        "the first line: the top"
    );
    assert_eq!(
        scroll_offset(30.0, view, max),
        0.0,
        "near the top: no scroll"
    );
    assert_eq!(scroll_offset(44.0, view, max), 0.0, "just a third down");
    assert_eq!(scroll_offset(330.0, view, max), 286.0, "the middle");
    assert_eq!(
        scroll_offset(710.0, view, max),
        max,
        "the last line: the end"
    );
    assert_eq!(scroll_offset(f32::INFINITY, view, max), max);
    assert_eq!(scroll_offset(100.0, view, 0.0), 0.0, "all of it fits");
    assert_eq!(scroll_offset(100.0, view, -5.0), 0.0, "a negative length");
    assert_eq!(scroll_offset(f32::NAN, view, max), 0.0, "not laid out");
    assert_eq!(scroll_offset(100.0, view, f32::NAN), 0.0);
}

#[test]
fn each_button_runs_its_command_and_pause_follows_the_state() {
    for paused in [false, true] {
        assert_eq!(click(Control::Stop, paused, false), Some(Click::Run(STOP)));
        assert_eq!(
            click(Control::Previous, paused, false),
            Some(Click::Run(PREVIOUS))
        );
        assert_eq!(
            click(Control::Repeat, paused, false),
            Some(Click::Run(REPEAT))
        );
        assert_eq!(
            click(Control::Speed, paused, false),
            None,
            "it opens its menu"
        );
        assert_eq!(click(Control::Close, paused, false), Some(Click::Close));
        for control in Control::ALL.into_iter().chain([Control::Close]) {
            assert!(control.enabled(false), "{control:?} works while reading");
        }
    }
    assert_eq!(click(Control::Pause, false, false), Some(Click::Run(PAUSE)));
    assert_eq!(click(Control::Pause, true, false), Some(Click::Run(RESUME)));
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
fn pause_and_stop_stay_at_the_right_edge_and_close_is_not_in_the_row() {
    let fixed = &Control::ALL[Control::ALL.len() - Control::FIXED..];
    assert_eq!(fixed, [Control::Pause, Control::Stop]);
    for control in [Control::Previous, Control::Repeat, Control::Speed] {
        assert!(!fixed.contains(&control), "{control:?} sits on the left");
    }
    assert_eq!(Control::ALL.len(), 5);
    assert!(
        !Control::ALL.contains(&Control::Close),
        "it sits in the top row"
    );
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

#[test]
fn a_sample_never_claims_the_place_and_a_reading_before_or_after_it_does() {
    let sample = Status {
        sample: Some(crate::service::Sampled {
            reading: 4,
            language: toolcrab_tts::Language::En,
            voice: None,
        }),
        ..status(true, false)
    };
    let reading = status(true, false);
    let place = at(nine());
    let claim = |status: &Status, place: Option<&ReadPlace>| {
        bar(Some(status), place).is_some().then_some(FIRMNESS)
    };
    for review in [None, Some(Firmness::Yields)] {
        let mut claims = Claims::default();
        claims.set(Occupant::Dictation, review);
        let review_holds = review.map(|_| Occupant::Dictation);
        for (status, place) in [(&sample, None), (&sample, Some(&place))] {
            claims.set(Occupant::Player, claim(status, place));
            assert_eq!(claims.holder(), review_holds, "a sample: {review:?}");
        }
        claims.set(Occupant::Player, claim(&reading, Some(&place)));
        assert_eq!(
            claims.holder(),
            Some(Occupant::Player),
            "a reading after it"
        );
        claims.set(Occupant::Player, claim(&sample, None));
        assert_eq!(claims.holder(), review_holds, "a sample after a reading");
    }
}

#[gpui::test]
fn a_move_of_the_place_notifies_only_the_player(cx: &mut gpui::TestAppContext) {
    use std::sync::Arc;
    let shared = Arc::new(crate::Shared::over(Arc::new(
        crate::tests::ReadsSeven::default(),
    )));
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
    shared.run();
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

#[gpui::test]
fn the_bar_lays_out_the_whole_text_and_follows_the_marked_unit(cx: &mut gpui::TestAppContext) {
    let shared = Arc::new(crate::Shared::over(Arc::new(
        crate::tests::ReadsSeven::default(),
    )));
    shared.run();
    *crate::lock(&shared.status) = Some(status(true, false));
    cx.update(|cx| {
        gpui_component::init(cx);
        cx.set_global(test_host());
        cx.set_global(TestSettings(Settings::default()));
    });
    let model = cx.update(|cx| ReadAloudModel::new(shared.clone(), cx));
    let place = cx.update(|cx| model.read(cx).place.clone());
    let (view, cx) = cx.add_window_view(|_, cx| PlayerView::new(model, place, cx));
    for _ in 0..2 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }
    view.read_with(cx, |view, _| {
        assert_eq!(view.followed, Some(2), "the marked unit is followed");
        assert_eq!(view.texts.len(), 5);
        assert_eq!(view.flow.paragraphs.len(), 5);
    });
}

thread_local! {
    static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn test_host() -> host::Host {
    host::Host {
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
        ..quiet_host()
    }
}

#[gpui::test]
fn a_click_runs_the_command_or_stores_the_speed(cx: &mut gpui::TestAppContext) {
    LOG.with(|log| log.borrow_mut().clear());
    cx.update(|cx| {
        cx.set_global(test_host());
        cx.set_global(TestSettings(Settings::default()));
        run(click(Control::Pause, true, false).unwrap(), cx);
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
        cx.set_global(TestSettings(Settings::default()));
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

/// The fake Escape watches of a test: opened, live, and each one's callback (kept after drop).
#[derive(Default)]
struct Watches {
    opened: usize,
    live: usize,
    most_live: usize,
    presses: Vec<Box<dyn Fn()>>,
    fail: bool,
}

thread_local! {
    static WATCHES: RefCell<Watches> = RefCell::default();
}

struct FakeWatch;

impl HotkeyRegistration for FakeWatch {}

impl Drop for FakeWatch {
    fn drop(&mut self) {
        WATCHES.with(|watches| watches.borrow_mut().live -= 1);
    }
}

fn open_fake(on_press: Box<dyn Fn()>) -> anyhow::Result<Box<dyn HotkeyRegistration>> {
    WATCHES.with(|watches| {
        let mut watches = watches.borrow_mut();
        if watches.fail {
            anyhow::bail!("no Escape here");
        }
        watches.opened += 1;
        watches.live += 1;
        watches.most_live = watches.most_live.max(watches.live);
        watches.presses.push(on_press);
        Ok(Box::new(FakeWatch) as Box<dyn HotkeyRegistration>)
    })
}

/// `(opened, live)` so far.
fn watches() -> (usize, usize) {
    WATCHES.with(|watches| {
        let watches = watches.borrow();
        (watches.opened, watches.live)
    })
}

/// Presses Escape through every watch opened so far, the dropped ones too.
fn press_escape(cx: &mut gpui::TestAppContext) {
    let presses = WATCHES.with(|watches| std::mem::take(&mut watches.borrow_mut().presses));
    presses.iter().for_each(|press| press());
    WATCHES.with(|watches| watches.borrow_mut().presses = presses);
    cx.run_until_parked();
}

/// A player global with the fake Escape watch, its window never opened: `settle` is what
/// `place` does before it.
fn player(fail: bool, cx: &mut gpui::TestAppContext) -> Entity<ReadAloudModel> {
    player_reading(fail, cx).0
}

/// `player`, and the model behind the read of a given text, which keeps what it was handed.
fn player_reading(
    fail: bool,
    cx: &mut gpui::TestAppContext,
) -> (Entity<ReadAloudModel>, Arc<crate::tests::ReadsSeven>) {
    LOG.with(|log| log.borrow_mut().clear());
    WATCHES.with(|watches| {
        *watches.borrow_mut() = Watches {
            fail,
            ..Watches::default()
        }
    });
    let reads = Arc::new(crate::tests::ReadsSeven::default());
    let model = cx.update(|cx| {
        cx.set_global(test_host());
        cx.set_global(TestSettings(Settings::default()));
        let shared = Arc::new(crate::Shared::over(reads.clone()));
        let model = ReadAloudModel::new(shared.clone(), cx);
        shared.run();
        cx.set_global(SharedGlobal(shared));
        let place = model.read(cx).place.clone();
        let view = cx.new(|cx| PlayerView::new(model.clone(), place.clone(), cx));
        cx.set_global(Player {
            model: model.clone(),
            place,
            view,
            window: PanelWindow::default(),
            stay: Stay::default(),
            leave: None,
        });
        install_escape(open_fake, cx);
        toolcrab_ui::panel::on_ask_back(Occupant::Player, give_up, cx);
        model
    });
    (model, reads)
}

/// Sets where the reading is, as the service tells it, without settling the player.
fn set_place(
    model: &Entity<ReadAloudModel>,
    place: Option<ReadPlace>,
    cx: &mut gpui::TestAppContext,
) {
    cx.update(|cx| {
        let entity = model.read(cx).place.clone();
        entity.update(cx, |entity, _| entity.place = place);
    });
}

/// The pointer comes over the bar's window or leaves it, as its root tells.
fn point(hovered: bool, cx: &mut gpui::TestAppContext) {
    cx.update(|cx| hover(hovered, cx));
    cx.run_until_parked();
}

fn ended(cx: &mut gpui::TestAppContext) -> Option<Bar> {
    cx.update(|cx| cx.global::<Player>().stay.ended.clone())
}

/// A reading of `nine` at unit 3, then its end while the pointer is over the window: the bar
/// stays ended.
///
/// Decision record: `docs/adr/0095-read-aloud-status-and-player.md`.
fn end_under_the_pointer(model: &Entity<ReadAloudModel>, cx: &mut gpui::TestAppContext) {
    set_place(model, Some(at(nine())), cx);
    assert!(settle_at(model, Some(status(true, false)), cx));
    point(true, cx);
    set_place(model, None, cx);
    assert!(settle_at(model, Some(status(true, false)), cx));
    assert!(settle_at(model, Some(status(false, false)), cx), "ended");
    assert!(ended(cx).is_some());
}

fn advance(ms: u64, cx: &mut gpui::TestAppContext) {
    cx.executor().advance_clock(Duration::from_millis(ms));
    cx.run_until_parked();
}

/// Sets the service's status to `status` and settles the player; whether its window is to show.
fn settle_at(
    model: &Entity<ReadAloudModel>,
    status: Option<Status>,
    cx: &mut gpui::TestAppContext,
) -> bool {
    cx.update(|cx| {
        model.update(cx, |model, _| model.status = status);
        settle(cx).visible
    })
}

fn dispatched() -> Vec<String> {
    LOG.with(|log| log.borrow().clone())
}

#[gpui::test]
fn the_escape_watch_is_held_while_the_window_shows_and_only_one(cx: &mut gpui::TestAppContext) {
    let model = player(false, cx);
    assert!(!settle_at(&model, None, cx));
    assert_eq!(watches(), (0, 0), "no reading, no watch");
    for _ in 0..3 {
        assert!(settle_at(&model, Some(status(true, false)), cx));
    }
    assert_eq!(watches(), (1, 1), "opened once while it shows");
    assert!(settle_at(&model, Some(status(true, true)), cx), "paused");
    assert_eq!(watches(), (1, 1));
    assert!(!settle_at(&model, Some(status(false, false)), cx));
    assert_eq!(watches(), (1, 0), "dropped when it hides");
    assert!(settle_at(&model, Some(status(true, false)), cx));
    assert_eq!(watches(), (2, 1), "a new reading holds it again");
    cx.update(|cx| {
        toolcrab_ui::panel::claim(Occupant::Dictation, Some(Firmness::Takes), cx);
    });
    assert!(!settle_at(&model, Some(status(true, false)), cx));
    assert_eq!(
        watches(),
        (2, 0),
        "a recording hides the bar and drops the watch"
    );
    assert_eq!(WATCHES.with(|watches| watches.borrow().most_live), 1);
}

#[gpui::test]
fn escape_while_reading_stops_as_close_does_and_a_late_one_does_nothing(
    cx: &mut gpui::TestAppContext,
) {
    let model = player(false, cx);
    assert!(settle_at(&model, Some(status(true, false)), cx));
    press_escape(cx);
    let stop = match click(Control::Stop, false, false) {
        Some(Click::Run(name)) => name.to_string(),
        other => panic!("Stop runs a command: {other:?}"),
    };
    assert_eq!(dispatched(), std::slice::from_ref(&stop));
    assert!(!settle_at(&model, Some(status(false, false)), cx));
    press_escape(cx);
    assert_eq!(dispatched(), [stop], "after the window hid");
}

#[gpui::test]
fn a_sample_holds_no_escape_watch(cx: &mut gpui::TestAppContext) {
    let model = player(false, cx);
    let sample = Status {
        sample: Some(crate::service::Sampled {
            reading: 4,
            language: toolcrab_tts::Language::En,
            voice: None,
        }),
        ..status(true, false)
    };
    assert!(!settle_at(&model, Some(sample), cx));
    assert_eq!(watches(), (0, 0));
    press_escape(cx);
    assert!(dispatched().is_empty());
}

#[gpui::test]
fn a_watch_that_cannot_open_leaves_the_bar_shown(cx: &mut gpui::TestAppContext) {
    let model = player(true, cx);
    for reading in [true, true, false, true] {
        assert_eq!(settle_at(&model, Some(status(reading, false)), cx), reading);
    }
    assert_eq!(watches(), (0, 0));
    assert!(cx.update(|cx| cx.global::<Escape>().warned));
    assert!(cx.update(|cx| cx.global::<Escape>().held.is_none()));
}

#[gpui::test]
fn a_reading_that_ends_under_the_pointer_stays_ended_and_elsewhere_the_bar_hides(
    cx: &mut gpui::TestAppContext,
) {
    let model = player(false, cx);
    end_under_the_pointer(&model, cx);
    assert_eq!(
        ended(cx).unwrap(),
        Bar {
            language: Some("ru"),
            texts: nine(),
            spoken: None,
            preparing: false,
            at: Some(At { unit: 3, units: 9 }),
            paused: false,
            ended: true,
        },
        "the text kept, nothing marked, nothing prepared"
    );
    for control in Control::ALL.into_iter().chain([Control::Close]) {
        let works = matches!(control, Control::Repeat | Control::Speed | Control::Close);
        assert_eq!(control.enabled(true), works, "{control:?}");
    }
    assert_eq!(click(Control::Repeat, false, true), Some(Click::ReadAgain));
    assert_eq!(click(Control::Close, false, true), Some(Click::Close));
    assert_eq!(click(Control::Speed, false, true), None, "its menu");
    assert_eq!(watches(), (1, 1), "Escape is held while it stays ended");
    assert!(cx.update(|cx| toolcrab_ui::panel::holds(Occupant::Player, cx)));
    assert!(
        settle_at(&model, Some(status(false, false)), cx),
        "it stays while nothing changes"
    );

    set_place(&model, Some(at(nine())), cx);
    assert!(settle_at(&model, Some(status(true, true)), cx));
    assert_eq!(ended(cx), None, "a new reading");
    point(false, cx);
    assert!(
        !settle_at(&model, Some(status(false, false)), cx),
        "elsewhere: hidden"
    );
    assert_eq!(ended(cx), None);
    assert_eq!(watches(), (1, 0), "and Escape dropped");
}

#[gpui::test]
fn stop_under_the_pointer_ends_the_reading_and_close_hides_the_bar(cx: &mut gpui::TestAppContext) {
    let model = player(false, cx);
    set_place(&model, Some(at(nine())), cx);
    assert!(settle_at(&model, Some(status(true, false)), cx));
    point(true, cx);
    cx.update(|cx| run(click(Control::Stop, false, false).unwrap(), cx));
    assert_eq!(dispatched(), [STOP], "the sound stops at once");
    assert!(settle_at(&model, Some(status(false, false)), cx));
    assert!(ended(cx).is_some(), "ended under the pointer");

    cx.update(|cx| run(click(Control::Close, false, true).unwrap(), cx));
    cx.run_until_parked();
    assert_eq!(ended(cx), None, "Close takes the ended bar away");
    assert!(!settle_at(&model, Some(status(false, false)), cx));
    assert_eq!(dispatched(), [STOP], "nothing more is stopped or read");
    assert_eq!(watches(), (1, 0));

    set_place(&model, Some(at(nine())), cx);
    assert!(settle_at(&model, Some(status(true, false)), cx));
    point(true, cx);
    cx.update(|cx| run(click(Control::Close, false, false).unwrap(), cx));
    assert_eq!(
        dispatched(),
        [STOP, STOP],
        "Close stops the reading that runs"
    );
    set_place(&model, None, cx);
    assert!(
        !settle_at(&model, Some(status(false, false)), cx),
        "and the bar goes, under the pointer too"
    );
    assert_eq!(ended(cx), None);
    set_place(&model, Some(at(nine())), cx);
    assert!(settle_at(&model, Some(status(true, false)), cx));
    point(true, cx);
    assert!(
        settle_at(&model, Some(status(false, false)), cx),
        "the next reading stays ended again"
    );
}

#[gpui::test]
fn an_ended_bar_goes_once_the_pointer_left_for_a_while_and_stays_while_it_is_back(
    cx: &mut gpui::TestAppContext,
) {
    let model = player(false, cx);
    end_under_the_pointer(&model, cx);
    advance(60_000, cx);
    assert!(ended(cx).is_some(), "under the pointer, without limit");
    point(false, cx);
    advance(ENDED_STAY.as_millis() as u64 - 1, cx);
    assert!(ended(cx).is_some(), "not yet");
    point(true, cx);
    advance(60_000, cx);
    assert!(ended(cx).is_some(), "the pointer came back in time");
    point(false, cx);
    cx.update(|cx| {
        cx.global_mut::<Player>().stay.menu_open = true;
        settle(cx);
    });
    advance(60_000, cx);
    assert!(ended(cx).is_some(), "the speed menu open counts as over it");
    cx.update(|cx| {
        cx.global_mut::<Player>().stay.menu_open = false;
        settle(cx);
    });
    advance(ENDED_STAY.as_millis() as u64, cx);
    assert_eq!(ended(cx), None, "gone");
    assert_eq!(watches(), (1, 0), "with its Escape watch");
    assert!(dispatched().is_empty());
}

/// Opens the speed menu by a click on Speed in a window of the bar.
fn open_speed_menu(model: &Entity<ReadAloudModel>, cx: &mut gpui::TestAppContext) {
    let place = cx.update(|cx| model.read(cx).place.clone());
    let (_, window) =
        cx.add_window_view(|_, cx| Framed(cx.new(|cx| PlayerView::new(model.clone(), place, cx))));
    window.run_until_parked();
    let speed = window
        .debug_bounds("read-aloud-player-Speed")
        .expect("drawn");
    window.simulate_click(speed.center(), gpui::Modifiers::none());
    window.run_until_parked();
    assert!(window.update(|_, cx| cx.global::<Player>().stay.menu_open));
}

#[gpui::test]
fn a_speed_menu_open_as_the_window_goes_holds_no_later_window(cx: &mut gpui::TestAppContext) {
    let model = player(false, cx);
    cx.update(gpui_component::init);
    let size = |cx: &mut gpui::TestAppContext| cx.update(|cx| settle(cx).size);
    for way in ["Close", "Escape", "a recording asks the place back"] {
        set_place(&model, Some(at(nine())), cx);
        assert!(settle_at(&model, Some(status(true, false)), cx));
        open_speed_menu(&model, cx);
        assert_eq!(size(cx), (SIZE.0, SIZE.1 + MENU_ROOM), "{way}: room for it");
        match way {
            "Close" => cx.update(|cx| run(Click::Close, cx)),
            "Escape" => press_escape(cx),
            _ => cx.update(|cx| {
                toolcrab_ui::panel::claim(Occupant::Dictation, Some(Firmness::Yields), cx);
                assert!(toolcrab_ui::panel::ask_back(Occupant::Dictation, cx));
            }),
        }
        cx.run_until_parked();
        set_place(&model, None, cx);
        assert!(!settle_at(&model, Some(status(false, false)), cx), "{way}");
        cx.update(|cx| toolcrab_ui::panel::claim(Occupant::Dictation, None, cx));

        set_place(&model, Some(at(nine())), cx);
        assert!(settle_at(&model, Some(status(true, false)), cx));
        assert_eq!(size(cx), SIZE, "{way}: the next window at the bar's size");
        end_under_the_pointer(&model, cx);
        point(false, cx);
        advance(ENDED_STAY.as_millis() as u64, cx);
        assert_eq!(ended(cx), None, "{way}: the ended bar times out");
    }
}

#[gpui::test]
fn repeat_on_an_ended_bar_reads_its_text_again_from_the_start(cx: &mut gpui::TestAppContext) {
    let (model, reads) = player_reading(false, cx);
    end_under_the_pointer(&model, cx);
    cx.update(|cx| run(click(Control::Repeat, false, true).unwrap(), cx));
    let given = crate::lock(&reads.given).clone();
    assert_eq!(given.len(), 1, "read once, as a given text");
    let (text, blocks) = text_of(&nine());
    assert_eq!((&given[0].0, &given[0].1), (&text, &blocks));
    assert!(dispatched().is_empty(), "no command");
    assert!(settle_at(&model, Some(status(true, false)), cx));
    assert_eq!(ended(cx), None);
    set_place(
        &model,
        Some(ReadPlace {
            unit: 0,
            ..at(nine())
        }),
        cx,
    );
    let running = cx.update(|cx| shown(cx)).unwrap();
    assert!(!running.ended);
    assert_eq!(running.at, Some(At { unit: 0, units: 9 }));
}

#[test]
fn the_text_read_again_gives_the_units_shown() {
    let read = |text: &str, blocks: &[TextBlock]| {
        let (pieces, shapes, cut) = crate::service::prepared(
            text,
            blocks,
            crate::service::MAX_READ_CHARS,
            toolcrab_tts::Language::En,
            toolcrab_tts::Portuguese::Brazil,
        );
        assert!(!cut);
        pieces
            .into_iter()
            .zip(shapes)
            .map(|(piece, (kind, marker))| UnitText {
                text: piece.text,
                language: "en",
                paragraph_end: piece.paragraph_end,
                kind,
                marker,
            })
            .collect::<Vec<_>>()
    };
    let page = "Getting started\n\nPick a mug. It should be clean, dry and large enough for \
                the whole pot. Fill it.\n\n1. Boil the water first, then pour it.\n\
                \u{2022} Wait.\nEnjoy.";
    let block = |end: &str, kind, marker| TextBlock {
        end: page.find(end).unwrap() + end.len(),
        kind,
        marker,
    };
    let blocks = [
        block("started\n\n", BlockKind::Heading, 0),
        block("Fill it.\n\n", BlockKind::Text, 0),
        block("pour it.\n", BlockKind::ListItem, 3),
        block("Wait.\n", BlockKind::ListItem, "\u{2022} ".len()),
        block("Enjoy.", BlockKind::Text, 0),
    ];
    for (text, blocks) in [(page, &blocks[..]), (page, &[][..])] {
        let shown = read(text, blocks);
        assert!(shown.len() >= 4, "{shown:?}");
        let (again, again_blocks) = text_of(&shown);
        assert_eq!(read(&again, &again_blocks), shown, "{again:?}");
    }
    assert_eq!(text_of(&[]), (String::new(), Vec::new()), "no units");
}

#[gpui::test]
fn escape_closes_as_the_close_button_while_reading_and_ended(cx: &mut gpui::TestAppContext) {
    let model = player(false, cx);
    set_place(&model, Some(at(nine())), cx);
    assert!(settle_at(&model, Some(status(true, false)), cx));
    point(true, cx);
    press_escape(cx);
    assert_eq!(dispatched(), [STOP], "a reading stops");
    assert!(
        !settle_at(&model, Some(status(false, false)), cx),
        "and does not stay ended"
    );
    assert_eq!(watches(), (1, 0));
    end_under_the_pointer(&model, cx);
    assert_eq!(watches(), (2, 1), "held while ended");
    press_escape(cx);
    assert_eq!(ended(cx), None, "an ended bar goes");
    assert_eq!(watches(), (2, 0), "dropped as it hides");
    assert_eq!(dispatched(), [STOP], "nothing more dispatched");
    press_escape(cx);
    assert_eq!(dispatched(), [STOP], "a late one does nothing");
}

#[gpui::test]
fn a_new_reading_replaces_an_ended_bar_and_a_recording_asking_the_place_closes_it(
    cx: &mut gpui::TestAppContext,
) {
    let model = player(false, cx);
    end_under_the_pointer(&model, cx);
    set_place(&model, None, cx);
    assert!(settle_at(&model, Some(status(true, false)), cx));
    assert_eq!(ended(cx), None, "a new reading, at once");
    let running = cx.update(|cx| shown(cx)).unwrap();
    assert!(!running.ended && running.preparing);

    end_under_the_pointer(&model, cx);
    cx.update(|cx| {
        toolcrab_ui::panel::claim(Occupant::Dictation, Some(Firmness::Yields), cx);
        assert!(toolcrab_ui::panel::holds(Occupant::Player, cx));
        assert!(toolcrab_ui::panel::ask_back(Occupant::Dictation, cx));
    });
    cx.run_until_parked();
    assert_eq!(ended(cx), None, "the ended bar gives the place up");
    assert!(cx.update(|cx| toolcrab_ui::panel::holds(Occupant::Dictation, cx)));
    assert!(dispatched().is_empty(), "nothing to stop");
    assert_eq!(watches(), (1, 0));
}

/// Decision record: `docs/adr/0095-read-aloud-status-and-player.md`.
#[gpui::test]
fn a_reading_that_replaces_another_and_stops_before_its_text_shows_no_earlier_text(
    cx: &mut gpui::TestAppContext,
) {
    let model = player(false, cx);
    let second = Status {
        reading_number: Some(2),
        ..status(true, false)
    };
    set_place(&model, Some(at(nine())), cx);
    assert!(settle_at(&model, Some(status(true, false)), cx));
    point(true, cx);
    assert!(settle_at(&model, Some(second.clone()), cx));
    let running = cx.update(|cx| shown(cx)).unwrap();
    assert!(
        running.texts.is_empty() && running.preparing,
        "not the earlier text"
    );
    set_place(&model, None, cx);
    assert!(settle_at(&model, Some(second.clone()), cx));
    assert!(
        !settle_at(&model, Some(status(false, false)), cx),
        "stopped before its text, under the pointer: no ended bar"
    );
    assert_eq!(ended(cx), None);

    set_place(
        &model,
        Some(ReadPlace {
            reading: 2,
            ..at(nine())
        }),
        cx,
    );
    assert!(settle_at(&model, Some(second), cx));
    point(true, cx);
    set_place(&model, None, cx);
    assert!(settle_at(&model, Some(status(false, false)), cx));
    assert_eq!(
        ended(cx).map(|bar| bar.texts),
        Some(nine()),
        "its own text stays"
    );
}

#[gpui::test]
fn a_sample_under_the_pointer_has_no_ended_bar(cx: &mut gpui::TestAppContext) {
    let model = player(false, cx);
    let sample = Status {
        sample: Some(crate::service::Sampled {
            reading: 4,
            language: toolcrab_tts::Language::En,
            voice: None,
        }),
        ..status(true, false)
    };
    set_place(&model, Some(at(nine())), cx);
    point(true, cx);
    assert!(!settle_at(&model, Some(sample), cx));
    assert!(!settle_at(&model, Some(status(false, false)), cx));
    assert_eq!(ended(cx), None);
    assert_eq!(watches(), (0, 0));
}

/// The player's view at the bar's size, as its window shows it.
struct Framed(Entity<PlayerView>);

impl Render for Framed {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(SIZE.0 as f32))
            .h(px(SIZE.1 as f32))
            .child(self.0.clone())
    }
}

/// The bar over a reading of `nine`, drawn in a window.
fn drawn_bar<'a>(
    model: &Entity<ReadAloudModel>,
    cx: &'a mut gpui::TestAppContext,
) -> &'a mut gpui::VisualTestContext {
    cx.update(gpui_component::init);
    let place = cx.update(|cx| model.read(cx).place.clone());
    let (_, window) =
        cx.add_window_view(|_, cx| Framed(cx.new(|cx| PlayerView::new(model.clone(), place, cx))));
    window.run_until_parked();
    window
}

fn center(control: Control, window: &mut gpui::VisualTestContext) -> gpui::Point<gpui::Pixels> {
    let selector = format!("read-aloud-player-{control:?}");
    window
        .debug_bounds(selector.leak())
        .expect("drawn")
        .center()
}

#[gpui::test]
fn a_double_click_on_the_text_seeks_once(cx: &mut gpui::TestAppContext) {
    let model = player(false, cx);
    set_place(&model, Some(at(nine())), cx);
    assert!(settle_at(&model, Some(status(true, false)), cx));
    let window = drawn_bar(&model, cx);
    let text = window.debug_bounds("read-aloud-player-text").unwrap();
    let first = text.origin + point_of(10.0, LINE_HEIGHT / 2.0);
    let last = gpui::point(text.left() + px(10.0), text.bottom() - px(10.0));
    click_at(first, 2, window);
    assert!(dispatched().is_empty(), "a row begun elsewhere");
    click_at(first, 1, window);
    let sought = dispatched();
    assert_eq!(sought.len(), 1, "{sought:?}");
    assert!(sought[0].starts_with(SEEK), "{sought:?}");
    for (at, click_count) in [(first, 2), (last, 3)] {
        click_at(at, click_count, window);
        assert_eq!(dispatched(), sought, "click {click_count}");
    }
    click_at(last, 1, window);
    let sought_again = dispatched();
    assert_eq!(sought_again.len(), 2, "a new click seeks again");
    assert_ne!(sought_again[0], sought_again[1], "to another unit");
}

fn point_of(x: f32, y: f32) -> gpui::Point<gpui::Pixels> {
    gpui::point(px(x), px(y))
}

#[gpui::test]
fn a_double_click_on_pause_or_resume_counts_once(cx: &mut gpui::TestAppContext) {
    for (paused, command) in [(false, PAUSE), (true, RESUME)] {
        let model = player(false, cx);
        set_place(&model, Some(at(nine())), cx);
        assert!(settle_at(&model, Some(status(true, paused)), cx));
        let window = drawn_bar(&model, cx);
        let pause = center(Control::Pause, window);
        click_at(pause, 1, window);
        model.update(window, |model, cx| {
            model.status = Some(status(true, !paused));
            cx.notify();
        });
        window.run_until_parked();
        for click_count in [2, 3] {
            click_at(pause, click_count, window);
            assert_eq!(dispatched(), [command], "click {click_count}");
        }
        window.update(|_, cx| cx.global_mut::<Escape>().set(false));
    }
}

#[gpui::test]
fn repeat_stop_and_close_take_the_first_click_of_a_row(cx: &mut gpui::TestAppContext) {
    for (control, command) in [
        (Control::Repeat, REPEAT),
        (Control::Stop, STOP),
        (Control::Close, STOP),
    ] {
        let model = player(false, cx);
        set_place(&model, Some(at(nine())), cx);
        assert!(settle_at(&model, Some(status(true, false)), cx));
        let window = drawn_bar(&model, cx);
        let button = center(control, window);
        click_at(button, 2, window);
        assert!(dispatched().is_empty(), "{control:?}: begun elsewhere");
        for click_count in [1, 2, 3] {
            click_at(button, click_count, window);
            assert_eq!(dispatched(), [command], "{control:?}, {click_count}");
        }
        window.update(|_, cx| cx.global_mut::<Escape>().set(false));
    }
}

#[gpui::test]
fn a_double_click_on_repeat_reads_an_ended_text_again_once(cx: &mut gpui::TestAppContext) {
    let (model, reads) = player_reading(false, cx);
    end_under_the_pointer(&model, cx);
    let window = drawn_bar(&model, cx);
    let repeat = center(Control::Repeat, window);
    for click_count in [1, 2, 3] {
        click_at(repeat, click_count, window);
        assert_eq!(crate::lock(&reads.given).len(), 1, "click {click_count}");
    }
}

#[gpui::test]
fn each_fast_click_on_previous_goes_back_and_none_of_a_row_begun_on_pause(
    cx: &mut gpui::TestAppContext,
) {
    let model = player(false, cx);
    set_place(&model, Some(at(nine())), cx);
    assert!(settle_at(&model, Some(status(true, false)), cx));
    let window = drawn_bar(&model, cx);
    let [previous, pause] = [Control::Previous, Control::Pause].map(|of| center(of, window));
    for click_count in [1, 2, 3] {
        click_at(previous, click_count, window);
        assert_eq!(dispatched(), vec![PREVIOUS; click_count]);
    }
    click_at(pause, 1, window);
    click_at(previous, 2, window);
    assert_eq!(dispatched(), [PREVIOUS, PREVIOUS, PREVIOUS, PAUSE]);
}

#[gpui::test]
fn a_double_click_on_speed_leaves_its_menu_open_and_the_window_with_room(
    cx: &mut gpui::TestAppContext,
) {
    let model = player(false, cx);
    set_place(&model, Some(at(nine())), cx);
    assert!(settle_at(&model, Some(status(true, false)), cx));
    let window = drawn_bar(&model, cx);
    let speed = center(Control::Speed, window);
    let state = |window: &mut gpui::VisualTestContext| {
        window.update(|_, cx| (cx.global::<Player>().stay.menu_open, settle(cx).size))
    };
    let shut = (false, SIZE);
    let open = (true, (SIZE.0, SIZE.1 + MENU_ROOM));
    for (row, expected) in [open, shut, open].into_iter().enumerate() {
        for click_count in [1, 2, 3] {
            click_at(speed, click_count, window);
            assert_eq!(state(window), expected, "row {row}, click {click_count}");
        }
    }
    assert!(dispatched().is_empty());
    click_at(speed - point_of(0.0, 40.0), 1, window);
    assert_eq!(dispatched().len(), 1, "a line of the drawn menu");
    assert_eq!(state(window), shut, "and the choice closes it");
    for click_count in [2, 3] {
        click_at(speed, click_count, window);
        assert_eq!(state(window), shut, "begun elsewhere, {click_count}");
    }
}

#[gpui::test]
fn a_later_click_of_the_row_that_opened_the_speeds_chooses_none(cx: &mut gpui::TestAppContext) {
    let model = player(false, cx);
    set_place(&model, Some(at(nine())), cx);
    assert!(settle_at(&model, Some(status(true, false)), cx));
    let window = drawn_bar(&model, cx);
    let speed = center(Control::Speed, window);
    let item = speed - point_of(0.0, 40.0);
    click_at(speed, 1, window);
    click_at(item, 2, window);
    assert!(dispatched().is_empty(), "{:?}", dispatched());
    click_at(speed, 1, window);
    click_at(item, 1, window);
    let stored = dispatched();
    assert_eq!(stored.len(), 1, "{stored:?}");
    assert!(
        stored[0].starts_with("read_aloud.speed_percent="),
        "{stored:?}"
    );
}

#[gpui::test]
fn the_window_tells_the_pointer_over_it_and_close_sits_at_the_top_right_over_the_text(
    cx: &mut gpui::TestAppContext,
) {
    let model = player(false, cx);
    cx.update(gpui_component::init);
    set_place(&model, Some(at(nine())), cx);
    assert!(settle_at(&model, Some(status(true, false)), cx));
    let place = cx.update(|cx| model.read(cx).place.clone());
    let (_, window) =
        cx.add_window_view(|_, cx| Framed(cx.new(|cx| PlayerView::new(model.clone(), place, cx))));
    window.run_until_parked();
    let hovered = |window: &mut gpui::VisualTestContext| {
        window.update(|_, cx| cx.global::<Player>().stay.hovered)
    };
    let drawn = |window: &mut gpui::VisualTestContext, selector: String| {
        window.debug_bounds(selector.leak()).expect("drawn")
    };
    let bounds = |window: &mut gpui::VisualTestContext, control: Control| {
        drawn(window, format!("read-aloud-player-{control:?}"))
    };
    let close = bounds(window, Control::Close);
    window.simulate_mouse_move(close.center(), None, gpui::Modifiers::none());
    window.run_until_parked();
    assert!(hovered(window), "over the window");
    window.simulate_event(gpui::MouseExitEvent {
        position: gpui::point(px(-5.0), px(-5.0)),
        pressed_button: None,
        modifiers: gpui::Modifiers::none(),
    });
    window.run_until_parked();
    assert!(!hovered(window), "the pointer left it");

    let (width, height) = (SIZE.0 as f32, SIZE.1 as f32);
    let icon = toolcrab_ui::tokens::ICON_BUTTON;
    let row = toolcrab_ui::tokens::PANEL_TOP_ROW;
    assert_eq!(
        close.size,
        gpui::size(px(icon), px(icon)),
        "the shared icon button"
    );
    assert_eq!(
        f32::from(close.right()),
        width - 1.0 - 8.0,
        "at the right end"
    );
    assert_eq!(
        f32::from(close.top()),
        1.0 + (row - icon) / 2.0,
        "in the top row"
    );
    let text = drawn(window, "read-aloud-player-text".into());
    assert!(close.bottom() <= text.top(), "over the text area");
    assert!(text.size.height > px(0.0), "the text area keeps a height");

    let mut right = 0.0;
    let mut row_top = height;
    for control in Control::ALL {
        let drawn = bounds(window, control);
        assert!(
            f32::from(drawn.left()) >= right,
            "{control:?} after the one before"
        );
        right = f32::from(drawn.right());
        row_top = row_top.min(f32::from(drawn.top()));
        assert!(drawn.bottom() <= px(height), "{control:?} inside the bar");
    }
    assert_eq!(right, width - 1.0 - 12.0, "Stop at the right edge");
    assert!(close.bottom() < px(row_top), "Close not in the button row");
    let pause = bounds(window, Control::Pause);
    let speed = bounds(window, Control::Speed);
    assert!(
        pause.left() > speed.right() + px(8.0),
        "Pause and Stop held at the right, apart from the others"
    );
    window.simulate_click(close.center(), gpui::Modifiers::none());
    window.run_until_parked();
    assert_eq!(dispatched(), [STOP], "the drawn Close stops the reading");
}
