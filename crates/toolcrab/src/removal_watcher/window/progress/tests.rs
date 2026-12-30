use std::rc::Rc;
use std::sync::mpsc::{TryRecvError, channel};
use std::time::{Duration, Instant};

use gpui::{Bounds, Element, Pixels, TestAppContext, VisualTestContext, accesskit};
use gpui_component::{ActiveTheme, Root};
use toolcrab_core::Settings;
use toolcrab_core::fault::{Cause as Why, Fault};
use toolcrab_platform::KeptFor;
use toolcrab_platform::removal_watch::Removal;
use toolcrab_ui::i18n::LANGUAGES;

use super::*;
use crate::agents::AgentId;
use crate::agents::connect::{Error, Problem, RunError};
use crate::removal_watcher::clean_up::{Kept, What};
use crate::removal_watcher::window::tests::{ask, click, only_window, press};
use crate::removal_watcher::window::{QuestionView, REMOVE, Stage, Texts, open_window};
use crate::uninstall::Cause;

mod switched_on;

fn removed(id: AgentId) -> Line {
    Line {
        what: What::Entry(id),
        became: Became::Removed(Vec::new()),
    }
}

fn failed() -> Line {
    Line {
        what: What::StartAtLogin,
        became: Became::Failed {
            cause: Cause::Os(Fault {
                cause: Why::DiskFull,
                reason: "raw".into(),
            }),
            files: Vec::new(),
        },
    }
}

/// A failure that quotes `said`.
fn failed_saying(said: &str) -> Line {
    let error = Error::Run(RunError {
        program: "/opt/bin/codex".into(),
        problem: Problem::Failed {
            code: Some(2),
            stderr: said.into(),
        },
    });
    Line {
        what: What::Entry(AgentId::Codex),
        became: Became::Failed {
            cause: Cause::Agent(error),
            files: vec!["/home/me/.codex/config.toml".into()],
        },
    }
}

fn not_understood() -> Line {
    Line {
        what: What::StartAtLogin,
        became: Became::Kept(Kept::Login(KeptFor::NotUnderstood)),
    }
}

/// The window after a click on Remove, with the clean-up begun.
fn started(cx: &mut TestAppContext) -> (Progress, VisualTestContext) {
    let (question, mut window) = ask(Removal::Gone, cx);
    click(REMOVE, 1, &mut window);
    let progress = question.start_clean_up();
    window.run_until_parked();
    (progress, window)
}

/// [`Progress::finish`] without the wait.
fn end(progress: &Progress, failed: bool, window: &mut VisualTestContext) {
    progress.tell(News::Ended { failed });
    window.run_until_parked();
}

fn shown<R>(window: &mut VisualTestContext, read: impl FnOnce(&Shown, &App) -> R) -> R {
    window.update(|window, cx| {
        let root = window.root::<Root>().unwrap().unwrap();
        let view = root.read(cx).view().clone();
        let view = view.downcast::<QuestionView>().unwrap();
        match &view.read(cx).stage {
            Stage::CleanUp(shown) => read(shown, cx),
            Stage::Question(_) => panic!("still the question"),
        }
    })
}

fn lines(window: &mut VisualTestContext) -> Vec<Line> {
    shown(window, |shown, _| shown.lines.clone())
}

/// What a screen reader gets as the name of the window's content: the headline.
fn headline(window: &mut VisualTestContext) -> String {
    shown(window, |shown, cx| {
        let content = shown.content(cx);
        let mut node = accesskit::Node::new(content.a11y_role().expect("a role"));
        content.write_a11y_info(&mut node);
        node.label().expect("a label").to_string()
    })
}

fn place(number: usize, window: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
    let id: &'static str = format!("removal-result-line-{number}").leak();
    window.debug_bounds(id)
}

/// Whether the line at the place `number` is wholly inside the list's visible part.
fn in_sight(number: usize, window: &mut VisualTestContext) -> bool {
    let list = window.debug_bounds(LINES).expect("the list");
    let line = place(number, window).expect("the line");
    line.top() >= list.top() - px(0.5) && line.bottom() <= list.bottom() + px(0.5)
}

#[gpui::test]
fn lines_arrive_one_by_one_in_order_with_the_newest_in_sight(cx: &mut TestAppContext) {
    let (progress, mut window) = started(cx);
    assert_eq!(headline(&mut window), result_text::in_progress("en"));
    let question = window.debug_bounds(REMOVE);
    assert!(question.is_none(), "the question is gone");
    assert!(place(0, &mut window).is_none(), "no line yet");

    let ids = [AgentId::Codex, AgentId::ClaudeCode, AgentId::OpenCode];
    let mut sent = Vec::new();
    for number in 0..20 {
        let line = match number % 4 {
            3 => failed(),
            other => removed(ids[other]),
        };
        sent.push(line.clone());
        progress.add(line);
        window.run_until_parked();
        assert_eq!(lines(&mut window), sent);
        assert!(in_sight(number, &mut window), "line {number}");
        assert!(place(number + 1, &mut window).is_none());
        assert!(window.debug_bounds(CLOSE).is_none(), "no Close button yet");
        let [text, list] = [HEADLINE, LINES].map(|id| window.debug_bounds(id).unwrap());
        assert!(text.bottom() <= list.top(), "the whole text is in sight");
        if number > 0 {
            let [before, this] = [number - 1, number].map(|n| place(n, &mut window).unwrap());
            assert!(before.bottom() <= this.top(), "{number} is below");
        }
    }
    assert!(!in_sight(0, &mut window), "20 lines need the scroll");
}

#[gpui::test]
fn the_end_shows_the_sentence_that_fits_the_lines(cx: &mut TestAppContext) {
    let codex = || removed(AgentId::Codex);
    for (sent, failed, expected) in [
        (vec![], false, End::Done),
        (vec![codex()], false, End::Done),
        (vec![codex(), failed()], true, End::SomeLeft),
        (vec![codex()], true, End::SomeLeft),
        (vec![not_understood()], false, End::SomeLeft),
        (vec![], true, End::NothingTried),
    ] {
        let (progress, mut window) = started(cx);
        for line in sent {
            progress.add(line);
        }
        end(&progress, failed, &mut window);
        assert_eq!(headline(&mut window), expected.text("en"));
        assert!(window.debug_bounds(CLOSE).is_some(), "{expected:?}");
        assert!(window.debug_bounds(HEADLINE).is_some(), "{expected:?}");
        drop(progress);
        cx.run_until_parked();
    }
}

#[gpui::test]
fn the_result_begins_with_what_is_left_and_keeps_the_order_otherwise(cx: &mut TestAppContext) {
    let (progress, mut window) = started(cx);
    let [codex, claude] = [AgentId::Codex, AgentId::ClaudeCode].map(removed);
    let mut sent = vec![codex.clone(), failed(), claude.clone(), not_understood()];
    let many = std::iter::repeat_n(codex.clone(), 20);
    sent.extend(many.clone());
    for line in sent {
        progress.add(line);
    }
    window.run_until_parked();
    assert!(!in_sight(1, &mut window), "the failure is out of sight");
    end(&progress, true, &mut window);
    let mut expected = vec![failed(), not_understood(), codex, claude];
    expected.extend(many);
    assert_eq!(lines(&mut window), expected);
    let list = window.debug_bounds(LINES).unwrap();
    let first = place(0, &mut window).unwrap();
    assert_eq!(first.top(), list.top(), "the result begins at its top");
    assert!(in_sight(0, &mut window), "{first:?} in {list:?}");
}

#[gpui::test]
fn a_long_failure_is_whole_and_scrolls_inside_the_smallest_window(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let settings = Rc::new(Settings::default());
    let smallest = cx.update(|cx| {
        let all = LANGUAGES.iter().flat_map(|language| {
            [Removal::InTrash, Removal::Gone]
                .map(|removal| Texts::new(language.code, removal, None))
        });
        all.min_by_key(|texts| super::super::window_size(texts, cx).height)
            .unwrap()
    });
    let question = cx
        .update(|cx| open_window(smallest, &settings, cx))
        .expect("open");
    let mut window = only_window(cx);
    let progress = question.start_clean_up();
    let words = "word ".repeat(40);
    for said in ["x".repeat(200), words] {
        progress.add(failed_saying(&said));
    }
    for _ in 0..6 {
        progress.add(removed(AgentId::Codex));
    }
    end(&progress, true, &mut window);

    let inside = window.update(|window, _| window.viewport_size());
    let list = window.debug_bounds(LINES).unwrap();
    let close = window.debug_bounds(CLOSE).unwrap();
    let headline = window.debug_bounds(HEADLINE).unwrap();
    assert!(headline.top() >= px(PADDING) && headline.bottom() <= list.top());
    assert!(list.size.height >= px(3.0 * BODY_LINE), "{list:?}");
    assert!(list.bottom() <= close.top());
    assert!(close.bottom() <= inside.height - px(PADDING));

    let text_width = f32::from(inside.width) - 2.0 * PADDING - MARK_WIDTH;
    for number in 0..2 {
        let text = result_text::line_text("en", &lines(&mut window)[number]);
        assert!(text.len() > 200, "the whole quote: {text}");
        let rows = wrapped(&text, text_width, &mut window);
        let line = place(number, &mut window).unwrap();
        assert!(line.right() <= inside.width - px(PADDING), "{line:?}");
        assert_eq!(f32::from(line.size.height), rows as f32 * BODY_LINE);
    }
    let last = 7;
    assert!(!in_sight(last, &mut window), "the list has to scroll");
    shown(&mut window, |shown, _| shown.scroll.scroll_to_bottom());
    window.update(|window, _| window.refresh());
    window.run_until_parked();
    assert!(in_sight(last, &mut window), "the list scrolls to its end");
    assert_eq!(window.debug_bounds(CLOSE), Some(close), "Close stays put");
}

fn wrapped(text: &str, width: f32, window: &mut VisualTestContext) -> usize {
    window.update(|_, cx| wrapped_in(text, width, cx))
}

fn wrapped_in(text: &str, width: f32, cx: &App) -> usize {
    let text_system = gpui::WindowTextSystem::new(cx.text_system().clone());
    let font = gpui::font(cx.theme().font_family.clone());
    toolcrab_ui::wrapped_lines_in(text, font, px(BODY_TEXT), width, &text_system)
}

#[gpui::test]
fn each_languages_headline_leaves_room_for_the_list(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        for language in LANGUAGES {
            for removal in [Removal::InTrash, Removal::Gone] {
                let code = language.code;
                let window = super::super::window_size(&Texts::new(code, removal, None), cx);
                let width = f32::from(window.width) - 2.0 * PADDING;
                let below = 3.0 * PADDING + super::super::BUTTON_HEIGHT;
                let room = |text: String| {
                    let headline = wrapped_in(&text, width, cx) as f32 * BODY_LINE;
                    f32::from(window.height) - PADDING - headline - below
                };
                for text in [
                    result_text::in_progress(code),
                    End::Done.text(code),
                    End::SomeLeft.text(code),
                ] {
                    assert!(room(text) >= 3.0 * BODY_LINE, "{code}");
                }
                for end in [End::NothingTried, End::NotConfirmed] {
                    let alone = room(end.text(code));
                    assert!(alone >= 0.0, "{code}: {end:?}: {alone}");
                }
            }
        }
    });
}

#[gpui::test]
fn the_window_cannot_be_closed_from_the_answer_to_the_end(cx: &mut TestAppContext) {
    let (question, mut window) = ask(Removal::Gone, cx);
    assert!(window.simulate_close(), "the open question may be closed");
    click(REMOVE, 1, &mut window);
    assert!(!window.simulate_close(), "answered");
    let progress = question.start_clean_up();
    window.run_until_parked();
    assert!(!window.simulate_close(), "started");
    progress.add(failed());
    window.run_until_parked();
    assert!(!window.simulate_close(), "a line is there");
    assert_eq!(progress.closed.try_recv(), Err(TryRecvError::Empty));
    end(&progress, true, &mut window);
    assert!(window.simulate_close(), "the result may be closed");
}

#[gpui::test]
fn close_takes_the_first_click_only(cx: &mut TestAppContext) {
    let (progress, mut window) = started(cx);
    end(&progress, false, &mut window);
    click(CLOSE, 2, &mut window);
    assert_eq!(cx.windows().len(), 1, "a row of clicks begun on Remove");
    assert_eq!(progress.closed.try_recv(), Err(TryRecvError::Empty));
    click(CLOSE, 1, &mut window);
    assert!(cx.windows().is_empty());
    assert_eq!(progress.closed.try_recv(), Err(TryRecvError::Disconnected));
}

#[gpui::test]
fn a_stray_key_does_not_close_the_result_but_tab_and_enter_do(cx: &mut TestAppContext) {
    let (progress, mut window) = started(cx);
    end(&progress, false, &mut window);
    for key in ["enter", "space", "escape"] {
        press(key, &mut window);
        assert_eq!(cx.windows().len(), 1, "{key}");
    }
    press("tab", &mut window);
    press("enter", &mut window);
    assert!(cx.windows().is_empty());
}

#[gpui::test]
fn finish_returns_only_after_the_person_closed_the_result(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (progress, mut window) = started(cx);
    let (sender, returned) = channel();
    let watcher = std::thread::spawn(move || {
        progress.add(removed(AgentId::Codex));
        progress.finish(false);
        sender.send(()).unwrap();
    });
    let start = Instant::now();
    while window.debug_bounds(CLOSE).is_none() {
        assert!(start.elapsed() < Duration::from_secs(10), "no result");
        std::thread::sleep(Duration::from_millis(5));
        window.run_until_parked();
    }
    let waited = returned.recv_timeout(Duration::from_millis(100));
    assert!(waited.is_err(), "it waits for the person");
    click(CLOSE, 1, &mut window);
    returned
        .recv_timeout(Duration::from_secs(10))
        .expect("it returns after Close");
    watcher.join().unwrap();
}

#[gpui::test]
fn without_its_window_the_clean_up_goes_on_and_finish_does_not_wait(cx: &mut TestAppContext) {
    let (progress, mut window) = started(cx);
    window.update(|window, _| window.remove_window());
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
    progress.add(failed());
    cx.run_until_parked();
    progress.finish(true);
}

#[gpui::test]
fn dropping_the_progress_closes_the_window(cx: &mut TestAppContext) {
    let (progress, _) = started(cx);
    drop(progress);
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
}
