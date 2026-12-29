//! The runner on a thread of its own with the windows of [`ThisSystem`], from the question to the
//! end. Only the clock, the facts, the clean-up itself and the removal of the watcher are fakes.

use std::sync::mpsc::Sender;
use std::thread::JoinHandle;

use anyhow::{Result, bail};
use log::Level;
use toolcrab_platform::removal_watch::trigger::WatcherPlaces;
use toolcrab_platform::removal_watch::{
    Answer, Facts, Lookup, Permit, Presence, Unanswered, Volume,
};

use super::*;
use crate::removal_watcher::this_system::{ThisSystem, clean_up_in_window};
use crate::removal_watcher::window::{KEEP, OpenQuestion, Request, Windows, serve};
use crate::removal_watcher::{Outside, run};

const LIMIT: Duration = Duration::from_secs(10);

type CleanUp = Box<dyn FnMut(&mut dyn FnMut(Line)) -> Result<()> + Send>;

struct Fake {
    system: ThisSystem,
    now: Instant,
    clean_up: CleanUp,
    did: Sender<String>,
}

impl Outside for Fake {
    type OpenQuestion = OpenQuestion;

    fn now(&mut self) -> Instant {
        self.now
    }

    fn wait(&mut self, how_long: Duration) {
        self.now += how_long;
    }

    fn read_facts(&mut self) -> Facts {
        Facts {
            program: Presence::Missing,
            same_file: Lookup::Nothing,
            app_at_known_place: Lookup::Nothing,
            stranded: Lookup::Nothing,
            volume: Volume::Mounted,
        }
    }

    fn open_question(&mut self, removal: Removal) -> Result<OpenQuestion, Unanswered> {
        self.system.open_question(removal)
    }

    fn wait_for_answer(
        &mut self,
        question: &mut OpenQuestion,
        how_long: Duration,
    ) -> Option<Result<Answer, Unanswered>> {
        self.system.wait_for_answer(question, how_long)
    }

    fn clean_up(&mut self, question: OpenQuestion, _permit: &Permit) -> Result<()> {
        clean_up_in_window(question, &mut self.clean_up)
    }

    fn remove_watcher(&mut self) -> Result<()> {
        self.did.send("the watcher is removed".into())?;
        Ok(())
    }

    fn log(&mut self, _: Level, line: &str) {
        self.did.send(line.into()).unwrap();
    }
}

fn system(windows: Windows) -> ThisSystem {
    let places = WatcherPlaces {
        job_files: Vec::new(),
        kept_folder: "/no/such/folder".into(),
    };
    ThisSystem { places, windows }
}

/// The windows of a GPUI that runs.
fn windows(cx: &mut TestAppContext) -> Windows {
    cx.executor().allow_parking();
    let (sender, requests) = mpsc::unbounded::<Request>();
    cx.update(|cx| {
        gpui_component::init(cx);
        serve(requests, Rc::new(Settings::default()), cx);
    });
    Windows(sender)
}

/// Runs the watcher on a thread; what it does comes through the receiver, which ends with it.
fn watch(windows: Windows, clean_up: CleanUp) -> (JoinHandle<()>, Receiver<String>) {
    let (did, done) = channel();
    let watcher = std::thread::spawn(move || {
        run(&mut Fake {
            system: system(windows),
            now: Instant::now(),
            clean_up,
            did,
        });
    });
    (watcher, done)
}

fn no_clean_up() -> CleanUp {
    Box::new(|_| panic!("nobody permitted a clean-up"))
}

/// Lets GPUI work until `ready`.
fn until(cx: &mut TestAppContext, what: &str, mut ready: impl FnMut(&mut TestAppContext) -> bool) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if ready(cx) {
            return;
        }
        assert!(start.elapsed() < LIMIT, "it never came: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn asked(cx: &mut TestAppContext) -> VisualTestContext {
    until(cx, "the question", |cx| !cx.windows().is_empty());
    only_window(cx)
}

fn next(done: &Receiver<String>) -> String {
    done.recv_timeout(LIMIT).expect("the watcher goes on")
}

const ASKING: &str = "removal watcher: Toolcrab was removed (Gone), asking";

#[gpui::test]
fn remove_shows_the_lines_then_the_result_and_waits_for_close(cx: &mut TestAppContext) {
    let some = || vec![removed(AgentId::Codex), removed(AgentId::ClaudeCode)];
    let cleaned = "removal watcher: cleaned up";
    let not_cleaned = "removal watcher: the clean-up failed: something stays";
    for (sent, fails, end, logged) in [
        (some(), false, End::Done, cleaned),
        (some(), true, End::SomeLeft, not_cleaned),
        (
            vec![removed(AgentId::Codex), failed()],
            true,
            End::SomeLeft,
            not_cleaned,
        ),
        (vec![], false, End::Done, cleaned),
        (vec![], true, End::NothingTried, not_cleaned),
    ] {
        let (go_on, may_end) = channel::<()>();
        let to_tell = sent.clone();
        let (watcher, done) = watch(
            windows(cx),
            Box::new(move |told| {
                to_tell.iter().cloned().for_each(&mut *told);
                may_end.recv_timeout(LIMIT)?;
                if fails {
                    bail!("something stays");
                }
                Ok(())
            }),
        );
        let mut window = asked(cx);
        assert_eq!(next(&done), ASKING);
        click(REMOVE, 1, &mut window);
        assert_eq!(next(&done), "removal watcher: answer Remove");

        until(cx, "the clean-up", |_| {
            window.debug_bounds(REMOVE).is_none() && lines(&mut window).len() == sent.len()
        });
        assert_eq!(lines(&mut window), sent, "in the order they were told");
        assert_eq!(headline(&mut window), result_text::in_progress("en"));
        assert!(window.debug_bounds(CLOSE).is_none(), "it still runs");

        go_on.send(()).unwrap();
        until(cx, "the result", |_| window.debug_bounds(CLOSE).is_some());
        assert_eq!(headline(&mut window), end.text("en"), "{sent:?} {fails}");
        let early = done.recv_timeout(Duration::from_millis(50));
        assert!(early.is_err(), "it waits for the person: {early:?}");

        click(CLOSE, 1, &mut window);
        let rest: Vec<String> = done.iter().collect();
        let last = ["removal watcher: removing itself", "the watcher is removed"];
        assert_eq!(rest, [logged, last[0], last[1]]);
        watcher.join().unwrap();
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
    }
}

#[gpui::test]
fn keep_everything_cleans_up_nothing_and_closes_the_window(cx: &mut TestAppContext) {
    let (watcher, done) = watch(windows(cx), no_clean_up());
    click(KEEP, 1, &mut asked(cx));
    let did: Vec<String> = done.iter().collect();
    assert_eq!(
        did,
        [
            ASKING,
            "removal watcher: answer KeepEverything",
            "removal watcher: removing itself",
            "the watcher is removed",
        ]
    );
    watcher.join().unwrap();
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
}

#[gpui::test]
fn a_closed_question_changes_nothing_and_the_watcher_stays(cx: &mut TestAppContext) {
    let (watcher, done) = watch(windows(cx), no_clean_up());
    asked(cx).update(|window, _| window.remove_window());
    cx.run_until_parked();
    let did: Vec<String> = done.iter().collect();
    let end = "removal watcher: nothing was changed: Unanswered(NoAnswer)";
    assert_eq!(did, [ASKING, end]);
    watcher.join().unwrap();
}

#[test]
fn when_no_window_can_open_nothing_is_changed_and_the_watcher_stays() {
    let (sender, requests) = mpsc::unbounded();
    drop(requests);
    let (watcher, done) = watch(Windows(sender), no_clean_up());
    let did: Vec<String> = done.iter().collect();
    let end = "removal watcher: nothing was changed: Unanswered(NoWindow)";
    assert_eq!(did, [ASKING, end]);
    watcher.join().unwrap();
}

#[gpui::test]
fn the_wait_for_an_answer_ends_at_its_limit_and_can_be_repeated(cx: &mut TestAppContext) {
    let (mut question, mut window) = ask(Removal::Gone, cx);
    let (sender, _requests) = mpsc::unbounded();
    let mut system = system(Windows(sender));
    for how_long in [Duration::ZERO, Duration::from_millis(30)] {
        let start = Instant::now();
        assert_eq!(system.wait_for_answer(&mut question, how_long), None);
        let waited = start.elapsed();
        assert!(waited >= how_long && waited < LIMIT, "{waited:?}");
    }
    click(REMOVE, 1, &mut window);
    let start = Instant::now();
    let answer = system.wait_for_answer(&mut question, 6 * LIMIT);
    assert_eq!(answer, Some(Ok(Answer::Remove)));
    assert!(start.elapsed() < LIMIT, "an answer ends the wait");
}
