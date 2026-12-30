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
    /// What a look at the program finds, before an answer and after it.
    program: [Presence; 2],
    did: Sender<String>,
}

impl Outside for Fake {
    type OpenQuestion = OpenQuestion;
    type Progress = Progress;

    fn now(&mut self) -> Instant {
        self.now
    }

    fn wait(&mut self, how_long: Duration) {
        self.now += how_long;
    }

    fn read_facts(&mut self) -> Facts {
        Facts {
            program: self.program[0],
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
        let end = self.system.wait_for_answer(question, how_long);
        if end.is_some() {
            self.program[0] = self.program[1];
        }
        end
    }

    fn show_nothing_removed(&mut self, question: OpenQuestion) {
        self.system.show_nothing_removed(question);
    }

    fn clean_up(&mut self, question: OpenQuestion, _permit: &Permit) -> (Progress, Result<()>) {
        clean_up_in_window(question, &mut self.clean_up)
    }

    fn show_result(&mut self, progress: Progress, failed: bool) {
        self.system.show_result(progress, failed);
    }

    fn delete_watcher(&mut self) -> Result<()> {
        self.system.delete_watcher()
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
    watch_until(windows, clean_up, Presence::Missing)
}

/// The same with what a look at the program finds after the answer.
fn watch_until(
    windows: Windows,
    clean_up: CleanUp,
    after_the_answer: Presence,
) -> (JoinHandle<()>, Receiver<String>) {
    watch_system(system(windows), clean_up, after_the_answer)
}

fn watch_system(
    system: ThisSystem,
    clean_up: CleanUp,
    after_the_answer: Presence,
) -> (JoinHandle<()>, Receiver<String>) {
    let (did, done) = channel();
    let watcher = std::thread::spawn(move || {
        run(&mut Fake {
            system,
            now: Instant::now(),
            clean_up,
            program: [Presence::Missing, after_the_answer],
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
        assert_eq!(next(&done), logged);
        let early = done.recv_timeout(Duration::from_millis(50));
        assert!(early.is_err(), "it waits for the person: {early:?}");

        click(CLOSE, 1, &mut window);
        let rest: Vec<String> = done.iter().collect();
        let last = ["removal watcher: removing itself", "the watcher is removed"];
        assert_eq!(rest, last);
        watcher.join().unwrap();
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
    }
}

#[gpui::test]
fn no_login_starts_the_watcher_again_once_the_result_is_shown(cx: &mut TestAppContext) {
    for locked in [false, true] {
        let folder = toolcrab_core::testing::TempDir::new("removal-watcher-result");
        let job = folder.path().join("job");
        let kept = folder.path().join("removal");
        std::fs::create_dir(&kept).unwrap();
        if locked {
            std::fs::create_dir(&job).unwrap();
        } else {
            std::fs::write(&job, "a job").unwrap();
        }
        let system = ThisSystem {
            places: WatcherPlaces {
                job_files: vec![job.clone()],
                kept_folder: kept.clone(),
            },
            windows: windows(cx),
        };
        let (watcher, done) = watch_system(system, Box::new(|_| Ok(())), Presence::Missing);
        let mut window = asked(cx);
        click(REMOVE, 1, &mut window);
        until(cx, "the result", |_| window.debug_bounds(CLOSE).is_some());
        assert_eq!(headline(&mut window), End::Done.text("en"));
        assert_eq!([job.exists(), kept.exists()], [locked; 2]);

        click(CLOSE, 1, &mut window);
        let logged: Vec<String> = done.iter().collect();
        let failure = "removal watcher: cannot delete its files: ";
        assert_eq!(logged.iter().any(|line| line.starts_with(failure)), locked);
        watcher.join().unwrap();
        cx.run_until_parked();
    }
}

#[gpui::test]
fn a_remove_that_removes_nothing_says_so_and_waits_for_close(cx: &mut TestAppContext) {
    for (program, why) in [
        (Presence::Unreadable, "Unknown"),
        (Presence::Present, "Back"),
    ] {
        let (watcher, done) = watch_until(windows(cx), no_clean_up(), program);
        let mut window = asked(cx);
        assert_eq!(next(&done), ASKING);
        click(REMOVE, 1, &mut window);
        assert_eq!(next(&done), "removal watcher: answer Remove");

        until(cx, "the reason", |cx| {
            assert!(!cx.windows().is_empty(), "{why}: it vanished");
            window.debug_bounds(CLOSE).is_some()
        });
        assert_eq!(headline(&mut window), End::NotConfirmed.text("en"));
        let early = done.recv_timeout(Duration::from_millis(50));
        assert!(early.is_err(), "it waits for the person: {early:?}");

        click(CLOSE, 1, &mut window);
        let rest: Vec<String> = done.iter().collect();
        let end = format!("removal watcher: nothing was changed: NotRemoved({why})");
        assert_eq!(rest, [end]);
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
