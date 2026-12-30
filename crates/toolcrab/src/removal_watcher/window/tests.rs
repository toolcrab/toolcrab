use std::cell::Cell;
use std::sync::mpsc::TryRecvError;

use gpui::{
    Element, KeyDownEvent, KeyUpEvent, Keystroke, MouseButton, MouseDownEvent, MouseUpEvent, Point,
    TestAppContext, VisualTestContext, accesskit,
};
use toolcrab_ui::i18n::LANGUAGES;

use super::*;

const NOW: Duration = Duration::ZERO;

/// Opens the question through [`serve`], as the watcher's thread does.
pub(super) fn ask(removal: Removal, cx: &mut TestAppContext) -> (OpenQuestion, VisualTestContext) {
    let (_, question) = asked(removal, cx);
    let question = question.try_recv().expect("the window is open");
    (question, only_window(cx))
}

/// 6.5 GB of downloads.
const DOWNLOADS: Option<Downloads> = Some(Downloads {
    bytes: Some(13 << 29),
});

/// A request for a computer with these downloads.
fn request(removal: Removal, opened: Sender<OpenQuestion>) -> Request {
    Request {
        removal,
        downloads: DOWNLOADS,
        opened,
    }
}

fn asked(
    removal: Removal,
    cx: &mut TestAppContext,
) -> (mpsc::UnboundedSender<Request>, Receiver<OpenQuestion>) {
    let (requests, served) = mpsc::unbounded();
    cx.update(|cx| {
        gpui_component::init(cx);
        serve(served, Rc::new(Settings::default()), cx);
    });
    let (opened, question) = channel();
    requests.unbounded_send(request(removal, opened)).unwrap();
    cx.run_until_parked();
    (requests, question)
}

pub(super) fn only_window(cx: &mut TestAppContext) -> VisualTestContext {
    let windows = cx.windows();
    assert_eq!(windows.len(), 1);
    let window = VisualTestContext::from_window(windows[0], cx);
    window.run_until_parked();
    window
}

pub(super) fn click(button: &'static str, click_count: usize, window: &mut VisualTestContext) {
    let position: Point<Pixels> = window.debug_bounds(button).expect(button).center();
    let button = MouseButton::Left;
    window.simulate_event(MouseDownEvent {
        position,
        button,
        click_count,
        ..Default::default()
    });
    window.simulate_event(MouseUpEvent {
        position,
        button,
        click_count,
        ..Default::default()
    });
    window.run_until_parked();
}

pub(super) fn press(key: &'static str, window: &mut VisualTestContext) {
    let keystroke = Keystroke::parse(key).unwrap();
    window.simulate_event(KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    window.simulate_event(KeyUpEvent { keystroke });
    window.run_until_parked();
}

#[gpui::test]
fn the_window_draws_the_title_every_sentence_and_both_buttons(cx: &mut TestAppContext) {
    let (_question, mut window) = ask(Removal::Gone, cx);
    for part in [
        "removal-question-title",
        "removal-question-sentence-0",
        "removal-question-sentence-1",
        "removal-question-sentence-2",
        "removal-question-sentence-3",
        KEEP,
        REMOVE,
    ] {
        assert!(window.debug_bounds(part).is_some(), "{part}");
    }
}

#[test]
fn the_first_sentence_says_where_the_program_is() {
    let first = |removal| Texts::new("en", removal, None).sentences[0].clone();
    assert_eq!(first(Removal::InTrash), "Toolcrab is in the Trash.");
    assert_eq!(
        first(Removal::Gone),
        "Toolcrab was removed from this computer."
    );
    let [trash, gone] =
        [Removal::InTrash, Removal::Gone].map(|removal| Texts::new("en", removal, DOWNLOADS));
    assert_eq!(trash.title, gone.title);
    assert_eq!(trash.sentences[1..], gone.sentences[1..]);
}

#[test]
fn only_with_downloads_the_question_says_that_they_go_and_what_stays() {
    let sentences = |downloads| Texts::new("en", Removal::Gone, downloads).sentences;
    let without = sentences(None);
    assert_eq!(without.len(), 3);
    for (downloads, size) in [
        (DOWNLOADS, " (6.5 GB)"),
        (Some(Downloads { bytes: None }), ""),
    ] {
        let with = sentences(downloads);
        assert_eq!(with[..3], without);
        let fourth = format!(
            "“Remove them” also deletes the models and updates that Toolcrab downloaded{size}. Your \
             settings, history and recordings stay."
        );
        assert_eq!(with[3..], [SharedString::from(fourth)]);
    }
}

#[gpui::test]
fn the_window_opens_with_the_texts_of_its_removal(cx: &mut TestAppContext) {
    for removal in [Removal::InTrash, Removal::Gone] {
        let (question, mut window) = ask(removal, cx);
        let shown = window.update(|window, cx| {
            let root = window.root::<Root>().unwrap().unwrap();
            let view = root.read(cx).view().clone();
            let view = view.downcast::<QuestionView>().unwrap();
            view.read(cx).texts.clone()
        });
        assert_eq!(shown, Texts::new("en", removal, DOWNLOADS));
        drop(question);
        cx.run_until_parked();
    }
}

#[gpui::test]
fn each_button_gives_its_answer_once_also_for_a_double_click(cx: &mut TestAppContext) {
    for (button, answer) in [(KEEP, Answer::KeepEverything), (REMOVE, Answer::Remove)] {
        let (question, mut window) = ask(Removal::Gone, cx);
        assert_eq!(question.wait(NOW), None, "not yet answered");
        click(button, 2, &mut window);
        assert_eq!(question.wait(NOW), None, "a row of clicks begun elsewhere");
        click(button, 1, &mut window);
        click(button, 2, &mut window);
        assert_eq!(question.answer.try_recv(), Ok(answer));
        assert_eq!(
            question.answer.try_recv(),
            Err(TryRecvError::Disconnected),
            "one answer"
        );
        drop(question);
        cx.run_until_parked();
    }
}

#[gpui::test]
fn after_an_answer_the_window_stays_and_the_other_button_answers_nothing(cx: &mut TestAppContext) {
    let (question, mut window) = ask(Removal::Gone, cx);
    click(KEEP, 1, &mut window);
    click(REMOVE, 1, &mut window);
    assert_eq!(cx.windows().len(), 1);
    assert_eq!(question.wait(NOW), Some(Ok(Answer::KeepEverything)));
    assert_eq!(question.wait(NOW), Some(Err(Unanswered::NoAnswer)));
}

#[gpui::test]
fn a_window_closed_without_a_click_gives_no_answer(cx: &mut TestAppContext) {
    let (question, mut window) = ask(Removal::InTrash, cx);
    window.update(|window, _| window.remove_window());
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
    assert_eq!(question.wait(NOW), Some(Err(Unanswered::NoAnswer)));
}

#[gpui::test]
fn a_stray_key_on_the_fresh_window_answers_nothing(cx: &mut TestAppContext) {
    let (question, mut window) = ask(Removal::Gone, cx);
    for key in ["enter", "space", "escape", "y", "enter"] {
        press(key, &mut window);
        assert_eq!(question.wait(NOW), None, "{key}");
    }
}

#[gpui::test]
fn the_keyboard_reaches_keep_first_and_remove_second(cx: &mut TestAppContext) {
    for (tabs, key, answer) in [
        (1, "enter", Answer::KeepEverything),
        (1, "space", Answer::KeepEverything),
        (2, "enter", Answer::Remove),
        (2, "space", Answer::Remove),
    ] {
        let (question, mut window) = ask(Removal::Gone, cx);
        for _ in 0..tabs {
            press("tab", &mut window);
        }
        assert_eq!(question.wait(NOW), None, "Tab alone answers nothing");
        press(key, &mut window);
        assert_eq!(question.wait(NOW), Some(Ok(answer)), "{tabs} {key}");
        drop(question);
        cx.run_until_parked();
    }
}

#[gpui::test]
fn the_wait_ends_after_its_time_with_the_question_still_open(cx: &mut TestAppContext) {
    let (question, mut window) = ask(Removal::Gone, cx);
    let how_long = Duration::from_millis(30);
    let start = std::time::Instant::now();
    assert_eq!(question.wait(how_long), None);
    assert!(start.elapsed() >= how_long);
    click(REMOVE, 1, &mut window);
    assert_eq!(question.wait(how_long), Some(Ok(Answer::Remove)));
}

#[gpui::test]
fn dropping_the_question_closes_the_window(cx: &mut TestAppContext) {
    let (question, _) = ask(Removal::Gone, cx);
    drop(question);
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
}

#[gpui::test]
fn a_click_after_the_question_was_dropped_answers_nothing(cx: &mut TestAppContext) {
    let (question, mut window) = ask(Removal::Gone, cx);
    drop(question);
    window.update(|window, cx| {
        let root = window.root::<Root>().unwrap().unwrap();
        let view = root.read(cx).view().clone();
        let view = view.downcast::<QuestionView>().unwrap();
        view.update(cx, |view, cx| view.answer(Answer::Remove, cx));
    });
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
}

#[gpui::test]
fn a_window_that_nobody_waits_for_any_more_closes(cx: &mut TestAppContext) {
    let (requests, question) = asked(Removal::Gone, cx);
    drop(question);
    let (opened, nobody) = channel();
    drop(nobody);
    let removal = Removal::Gone;
    requests.unbounded_send(request(removal, opened)).unwrap();
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
}

#[gpui::test]
fn a_second_question_can_follow_the_first(cx: &mut TestAppContext) {
    let (requests, first) = asked(Removal::Gone, cx);
    drop(first.try_recv().unwrap());
    cx.run_until_parked();
    let (opened, second) = channel();
    let removal = Removal::InTrash;
    requests.unbounded_send(request(removal, opened)).unwrap();
    cx.run_until_parked();
    let second = second.try_recv().expect("open");
    click(KEEP, 1, &mut only_window(cx));
    assert_eq!(second.wait(NOW), Some(Ok(Answer::KeepEverything)));
}

fn never_started(_: Requests) {
    panic!("GPUI was started");
}

#[test]
fn a_run_that_asks_nothing_never_starts_gpui() {
    let (sender, ended) = channel();
    host(move |_windows| sender.send(()).unwrap(), never_started);
    assert_eq!(ended.try_recv(), Ok(()), "it returns after the run");
}

#[test]
fn when_gpui_cannot_start_each_question_ends_without_a_window() {
    for panics in [false, true] {
        let (sender, answers) = channel();
        let starts = Cell::new(0);
        host(
            move |windows| {
                for removal in [Removal::Gone, Removal::InTrash] {
                    sender.send(windows.open(removal).err()).unwrap();
                }
            },
            |_requests| {
                starts.set(starts.get() + 1);
                assert!(!panics, "no display server");
            },
        );
        let answers: Vec<_> = answers.iter().collect();
        assert_eq!(answers, [Some(Unanswered::NoWindow); 2], "panics: {panics}");
        assert_eq!(starts.get(), 1);
    }
}

#[test]
fn the_language_comes_from_the_config_file_and_a_bad_file_gives_the_default() {
    let folder = toolcrab_core::testing::TempDir::new("removal-question-settings");
    let config = folder.path().join("config.toml");
    let default = language::locale_of(&Settings::default());
    assert_eq!(language::locale_of(&read_settings(&config)), default);
    assert!(!config.exists(), "reading writes nothing");

    std::fs::write(
        &config,
        "theme = \"dark\"\n[general]\nlanguage = \"pt-BR\"\n",
    )
    .unwrap();
    let settings = read_settings(&config);
    assert_eq!(language::locale_of(&settings), "pt-BR");
    assert_eq!(settings.theme, ThemeMode::Dark);

    let broken = "[general\nlanguage = \"pt-BR\"\n";
    std::fs::write(&config, broken).unwrap();
    assert_eq!(language::locale_of(&read_settings(&config)), default);
    assert_eq!(std::fs::read_to_string(&config).unwrap(), broken);
}

#[gpui::test]
fn the_theme_follows_the_settings_and_else_the_system(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        for (theme, system, dark) in [
            (ThemeMode::System, WindowAppearance::Dark, true),
            (ThemeMode::System, WindowAppearance::Light, false),
            (ThemeMode::Light, WindowAppearance::Dark, false),
            (ThemeMode::Dark, WindowAppearance::Light, true),
        ] {
            let settings = Settings {
                theme,
                ..Default::default()
            };
            show_theme(&settings, system, cx);
            assert_eq!(cx.theme().mode.is_dark(), dark, "{theme:?} {system:?}");
        }
    });
}

#[test]
fn a_screen_reader_hears_the_whole_question() {
    let texts = Texts::new("en", Removal::InTrash, DOWNLOADS);
    let node_of = |element: Stateful<Div>| {
        let mut node = accesskit::Node::new(element.a11y_role().expect("a role"));
        element.write_a11y_info(&mut node);
        node
    };
    let whole = node_of(dialog(&texts));
    assert_eq!(whole.role(), Role::AlertDialog);
    assert_eq!(whole.label(), Some(texts.title.as_ref()));
    let description = whole.description().expect("a description");
    let heading = node_of(title(&texts.title));
    assert_eq!(heading.role(), Role::Heading);
    assert_eq!(heading.label(), Some(texts.title.as_ref()));
    for text in &texts.sentences {
        assert!(description.contains(text.as_ref()), "{text}");
        assert_eq!(node_of(sentence((0, text))).label(), Some(text.as_ref()));
    }
}

#[test]
fn the_texts_are_written_in_each_language_and_name_both_buttons() {
    let parts = |texts: &Texts| {
        let mut parts = vec![
            texts.title.clone(),
            texts.remove.clone(),
            texts.keep.clone(),
        ];
        parts.extend(texts.sentences.iter().cloned());
        parts
    };
    for (removal, downloads) in [
        (Removal::InTrash, DOWNLOADS),
        (Removal::Gone, Some(Downloads { bytes: None })),
    ] {
        let english = parts(&Texts::new("en", removal, downloads));
        for language in LANGUAGES {
            let texts = Texts::new(language.code, removal, downloads);
            assert_eq!(texts.sentences.len(), 4);
            assert!(texts.sentences[3].contains(texts.remove.as_ref()));
            let sized = texts.sentences[3].contains("6.5 GB");
            assert_eq!(sized, downloads == DOWNLOADS, "{}", language.code);
            for (text, english) in parts(&texts).iter().zip(&english) {
                let shown = format!("{}: {text}", language.code);
                assert!(!text.is_empty(), "{shown}");
                assert!(!text.contains("removal_question"), "{shown}");
                assert!(!text.contains("%{"), "{shown}");
                assert!(language.code == "en" || text != english, "{shown}");
            }
            for button in [&texts.remove, &texts.keep] {
                assert!(
                    texts.sentences[2].contains(button.as_ref()),
                    "{}: the third sentence says what {button} does",
                    language.code
                );
            }
        }
    }
}

#[gpui::test]
fn each_language_is_drawn_whole(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let settings = Rc::new(Settings::default());
    for language in LANGUAGES {
        for removal in [Removal::InTrash, Removal::Gone] {
            let code = language.code;
            let texts = Texts::new(code, removal, DOWNLOADS);
            let question = cx
                .update(|cx| open_window(texts, &settings, cx))
                .expect("open");
            let mut window = only_window(cx);
            let inside = window.update(|window, _| window.viewport_size());
            let mut end = px(PADDING);
            for part in [
                "removal-question-title",
                "removal-question-sentence-0",
                "removal-question-sentence-1",
                "removal-question-sentence-2",
                "removal-question-sentence-3",
            ] {
                let bounds = window.debug_bounds(part).expect(part);
                assert!(bounds.top() >= end, "{code}: {part} covers no other");
                assert!(bounds.right() <= inside.width - px(PADDING), "{code}");
                end = bounds.bottom();
            }
            let [keep, remove] = [KEEP, REMOVE].map(|id| window.debug_bounds(id).expect(id));
            assert!(end <= keep.top() - px(PADDING), "{code}: the texts fit");
            assert!(keep.left() >= px(PADDING), "{code}: both buttons fit");
            assert!(keep.right() <= remove.left(), "{code}");
            assert_eq!(keep.top(), remove.top(), "{code}: one row");
            for button in [keep, remove] {
                assert!(button.bottom() <= inside.height - px(PADDING), "{code}");
                assert!(button.right() <= inside.width - px(PADDING), "{code}");
            }
            drop(question);
            cx.run_until_parked();
        }
    }
}
