use std::cell::RefCell;
use std::rc::Rc;

use anyhow::bail;
use toolcrab_platform::removal_watch::{LOOK_WHILE_MISSING, Lookup, Place, Presence, Volume};

use super::*;

/// What the runner did, in order; looks at the system are counted apart.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Did {
    Wait(Duration),
    Open(Removal),
    WaitForAnswer(Duration),
    Close,
    CleanUp,
    DeleteWatcher,
    ShowResult { failed: bool },
    ShowNothingRemoved,
    RemoveWatcher,
    LogError(String),
}

type Record = Rc<RefCell<Vec<Did>>>;

struct FakeQuestion(Record);

impl Drop for FakeQuestion {
    fn drop(&mut self) {
        self.0.borrow_mut().push(Did::Close);
    }
}

/// A system whose clock moves only by the waits.
struct Fake {
    start: Instant,
    passed: Duration,
    looks: usize,
    /// The facts at a number of seconds after the start, for the look with this index.
    facts: Box<dyn Fn(u64, usize) -> Facts>,
    /// The end of the question, at a number of seconds after the start.
    end: Option<(u64, Result<Answer, Unanswered>)>,
    window: bool,
    clean_up_fails: bool,
    delete_fails: bool,
    remove_fails: bool,
    did: Record,
}

impl Fake {
    fn new(facts: impl Fn(u64, usize) -> Facts + 'static) -> Self {
        Self {
            start: Instant::now(),
            passed: Duration::ZERO,
            looks: 0,
            facts: Box::new(facts),
            end: None,
            window: true,
            clean_up_fails: false,
            delete_fails: false,
            remove_fails: false,
            did: Record::default(),
        }
    }

    fn question_ends(mut self, second: u64, end: Result<Answer, Unanswered>) -> Self {
        self.end = Some((second, end));
        self
    }

    fn push(&self, did: Did) {
        self.did.borrow_mut().push(did);
    }

    /// Runs to the end; what was done, without the waits before a question.
    fn run(&mut self) -> Vec<Did> {
        run(self);
        let did = self.did.borrow();
        did.iter()
            .filter(|did| !matches!(did, Did::Wait(_)))
            .cloned()
            .collect()
    }

    fn waits(&self) -> Vec<Duration> {
        let did = self.did.borrow();
        did.iter()
            .filter_map(|did| match did {
                Did::Wait(how_long) => Some(*how_long),
                _ => None,
            })
            .collect()
    }
}

impl Outside for Fake {
    type OpenQuestion = FakeQuestion;
    type Progress = FakeQuestion;

    fn now(&mut self) -> Instant {
        self.start + self.passed
    }

    fn wait(&mut self, how_long: Duration) {
        self.passed += how_long;
        assert!(self.passed < Duration::from_secs(3600), "it never ends");
        self.push(Did::Wait(how_long));
    }

    fn read_facts(&mut self) -> Facts {
        self.looks += 1;
        (self.facts)(self.passed.as_secs(), self.looks - 1)
    }

    fn open_question(&mut self, removal: Removal) -> Result<FakeQuestion, Unanswered> {
        if !self.window {
            return Err(Unanswered::NoWindow);
        }
        self.push(Did::Open(removal));
        Ok(FakeQuestion(self.did.clone()))
    }

    fn wait_for_answer(
        &mut self,
        _question: &mut FakeQuestion,
        how_long: Duration,
    ) -> Option<Result<Answer, Unanswered>> {
        self.push(Did::WaitForAnswer(how_long));
        let until = self.passed + how_long;
        assert!(until < Duration::from_secs(3600), "it never ends");
        match self.end {
            Some((second, end)) if Duration::from_secs(second) <= until => {
                self.passed = self.passed.max(Duration::from_secs(second));
                Some(end)
            }
            _ => {
                self.passed = until;
                None
            }
        }
    }

    fn show_nothing_removed(&mut self, _question: FakeQuestion) {
        self.push(Did::ShowNothingRemoved);
    }

    fn clean_up(&mut self, question: FakeQuestion, _permit: &Permit) -> (FakeQuestion, Result<()>) {
        self.push(Did::CleanUp);
        let result = if self.clean_up_fails {
            Err(anyhow::anyhow!("a config is read-only"))
        } else {
            Ok(())
        };
        (question, result)
    }

    fn show_result(&mut self, _progress: FakeQuestion, failed: bool) {
        self.push(Did::ShowResult { failed });
    }

    fn delete_watcher(&mut self) -> Result<()> {
        self.push(Did::DeleteWatcher);
        if self.delete_fails {
            bail!("a job file is locked");
        }
        Ok(())
    }

    fn remove_watcher(&mut self) -> Result<()> {
        self.push(Did::RemoveWatcher);
        if self.remove_fails {
            bail!("a job file stays");
        }
        Ok(())
    }

    fn log(&mut self, level: Level, line: &str) {
        if level == Level::Error {
            self.push(Did::LogError(line.to_string()));
        }
    }
}

const SECOND: Duration = Duration::from_secs(1);

fn gone() -> Facts {
    Facts {
        program: Presence::Missing,
        same_file: Lookup::Nothing,
        app_at_known_place: Lookup::Nothing,
        stranded: Lookup::Nothing,
        volume: Volume::Mounted,
    }
}

fn present() -> Facts {
    Facts {
        program: Presence::Present,
        ..gone()
    }
}

fn gone_until(second: u64) -> impl Fn(u64, usize) -> Facts {
    move |now, _| if now < second { gone() } else { present() }
}

fn asking(times: usize) -> Vec<Did> {
    vec![Did::WaitForAnswer(LOOK_WHILE_ASKING); times]
}

#[test]
fn a_program_that_is_there_ends_the_run_at_once() {
    let mut fake = Fake::new(|_, _| present());
    assert_eq!(fake.run(), []);
    assert_eq!(fake.passed, Duration::ZERO);
    assert_eq!(fake.looks, 2, "the look and the last look");
}

#[test]
fn a_program_that_is_back_before_the_30_seconds_are_over_brings_no_question() {
    for second in [1, 2, 29, 30] {
        let mut fake = Fake::new(gone_until(second));
        assert_eq!(fake.run(), [], "back after {second} s");
        assert!(fake.passed >= SECOND * second as u32, "{second}");
    }
}

#[test]
fn the_question_comes_after_exactly_the_waits_of_the_steps() {
    let mut fake = Fake::new(|_, _| gone()).question_ends(30, Err(Unanswered::NoAnswer));
    let did = fake.run();
    assert_eq!(did[0], Did::Open(Removal::Gone));
    assert_eq!(fake.waits(), [LOOK_WHILE_MISSING; 15]);
    assert_eq!(fake.passed, 30 * SECOND);
}

#[test]
fn an_app_in_the_trash_is_asked_about_as_such() {
    let mut fake = Fake::new(|_, _| Facts {
        same_file: Lookup::Found(Place::Trash),
        ..gone()
    })
    .question_ends(31, Err(Unanswered::NoAnswer));
    assert_eq!(fake.run()[0], Did::Open(Removal::InTrash));
}

#[test]
fn an_unreadable_fact_at_the_30_second_look_brings_no_question() {
    let unreadable = [
        Facts {
            program: Presence::Unreadable,
            ..gone()
        },
        Facts {
            same_file: Lookup::Unreadable,
            ..gone()
        },
        Facts {
            volume: Volume::Unreadable,
            ..gone()
        },
    ];
    for facts in unreadable {
        let what = format!("{facts:?}");
        let mut fake = Fake::new(move |now, _| if now < 30 { gone() } else { facts.clone() });
        assert_eq!(fake.run(), [], "{what}");
        assert_eq!(fake.passed, 30 * SECOND, "{what}");
    }
}

#[test]
fn a_removal_between_the_first_and_the_last_look_gets_the_full_wait() {
    let mut fake = Fake::new(|_, look| if look == 0 { present() } else { gone() })
        .question_ends(30, Err(Unanswered::NoAnswer));
    assert_eq!(fake.run()[0], Did::Open(Removal::Gone));
    assert_eq!(fake.waits(), [LOOK_WHILE_MISSING; 15]);
}

#[test]
fn an_open_question_closes_itself_when_the_program_is_back() {
    let mut fake = Fake::new(gone_until(41));
    let mut wanted = vec![Did::Open(Removal::Gone)];
    wanted.extend(asking(3));
    wanted.push(Did::Close);
    assert_eq!(fake.run(), wanted, "looks at 35, 40 and 45 s");
}

#[test]
fn an_open_question_stays_open_while_a_fact_cannot_be_read() {
    let mut fake = Fake::new(|now, _| Facts {
        volume: if now == 35 {
            Volume::Unreadable
        } else {
            Volume::Mounted
        },
        ..gone()
    })
    .question_ends(37, Ok(Answer::KeepEverything));
    let mut wanted = vec![Did::Open(Removal::Gone)];
    wanted.extend(asking(2));
    wanted.extend([Did::Close, Did::RemoveWatcher]);
    assert_eq!(fake.run(), wanted);
}

#[test]
fn remove_cleans_up_deletes_the_watchers_files_shows_the_result_and_ends_the_job_last() {
    let mut fake = Fake::new(|_, _| gone()).question_ends(33, Ok(Answer::Remove));
    assert_eq!(
        fake.run(),
        [
            Did::Open(Removal::Gone),
            Did::WaitForAnswer(LOOK_WHILE_ASKING),
            Did::CleanUp,
            Did::DeleteWatcher,
            Did::ShowResult { failed: false },
            Did::Close,
            Did::RemoveWatcher,
        ]
    );
}

#[test]
fn files_of_the_watcher_that_stay_are_logged_and_do_not_hide_the_result() {
    let mut fake = Fake::new(|_, _| gone()).question_ends(33, Ok(Answer::Remove));
    fake.delete_fails = true;
    fake.remove_fails = true;
    let error = |line: &str| Did::LogError(format!("removal watcher: cannot {line}"));
    assert_eq!(
        fake.run()[2..],
        [
            Did::CleanUp,
            Did::DeleteWatcher,
            error("delete its files: a job file is locked"),
            Did::ShowResult { failed: false },
            Did::Close,
            Did::RemoveWatcher,
            error("remove itself: a job file stays"),
        ]
    );
}

#[test]
fn remove_does_nothing_and_says_so_when_the_facts_after_the_click_show_no_removal() {
    let unreadable = |now, _| Facts {
        stranded: if now < 33 {
            Lookup::Nothing
        } else {
            Lookup::Unreadable
        },
        ..gone()
    };
    for mut fake in [Fake::new(gone_until(33)), Fake::new(unreadable)] {
        fake = fake.question_ends(33, Ok(Answer::Remove));
        assert_eq!(
            fake.run(),
            [
                Did::Open(Removal::Gone),
                Did::WaitForAnswer(LOOK_WHILE_ASKING),
                Did::ShowNothingRemoved,
                Did::Close,
            ]
        );
    }
}

#[test]
fn a_failed_clean_up_is_reported_and_the_watcher_still_goes_last() {
    let mut fake = Fake::new(|_, _| gone()).question_ends(33, Ok(Answer::Remove));
    fake.clean_up_fails = true;
    let did = fake.run();
    assert_eq!(
        did[2..],
        [
            Did::CleanUp,
            Did::LogError("removal watcher: the clean-up failed: a config is read-only".into()),
            Did::DeleteWatcher,
            Did::ShowResult { failed: true },
            Did::Close,
            Did::RemoveWatcher,
        ]
    );
}

#[test]
fn keep_everything_only_removes_the_watcher() {
    let mut fake = Fake::new(|_, _| gone()).question_ends(30, Ok(Answer::KeepEverything));
    assert_eq!(
        fake.run(),
        [
            Did::Open(Removal::Gone),
            Did::WaitForAnswer(LOOK_WHILE_ASKING),
            Did::Close,
            Did::RemoveWatcher,
        ]
    );
}

#[test]
fn without_a_window_nothing_is_changed_and_the_watcher_stays() {
    let mut fake = Fake::new(|_, _| gone());
    fake.window = false;
    assert_eq!(fake.run(), []);
    assert_eq!(fake.passed, 30 * SECOND, "the wait does not start again");
}

#[test]
fn a_question_without_an_answer_changes_nothing_and_does_not_come_again() {
    let mut fake = Fake::new(|_, _| gone()).question_ends(36, Err(Unanswered::NoAnswer));
    let mut wanted = vec![Did::Open(Removal::Gone)];
    wanted.extend(asking(2));
    wanted.push(Did::Close);
    assert_eq!(fake.run(), wanted);
    assert_eq!(fake.passed, 36 * SECOND);
}

#[test]
fn a_watcher_that_cannot_remove_itself_logs_it_and_ends() {
    let mut fake = Fake::new(|_, _| gone()).question_ends(30, Ok(Answer::KeepEverything));
    fake.remove_fails = true;
    let did = fake.run();
    assert_eq!(
        did[3..],
        [
            Did::RemoveWatcher,
            Did::LogError("removal watcher: cannot remove itself: a job file stays".into()),
        ]
    );
}
