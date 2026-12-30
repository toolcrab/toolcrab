//! The thread `toolcrab-dictation-calls` runs the changing calls of
//! [`crate::service::DictationHandle`] in order, off the main thread: they wait for the controller,
//! and a start opens the microphone. A command answers at once with its call's number and is asked
//! again for the answer (`dictation.status --call`); the newest [`KEPT`] answers are kept.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

use anyhow::Result;
use serde_json::Value;

use crate::service::{Error, Fault};

/// Finished answers kept for asking; an older one is dropped.
pub const KEPT: usize = 16;

/// Why a call that never got to its answer changed nothing.
const NO_ANSWER: &str = "the call ended without an answer";

type Job = Box<dyn FnOnce() + Send>;

/// Why a call changed nothing.
#[derive(Debug, Clone, PartialEq)]
pub struct Refused {
    pub error: Error,
    /// For the CLI and agents, in English.
    pub reason: String,
}

/// What asking for a call's answer gives.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Ready(Result<Value, Refused>),
    Running,
    /// Never submitted, already asked for, or dropped as too old.
    Unknown,
}

#[derive(Default)]
struct Answers {
    next: u64,
    running: BTreeSet<u64>,
    done: BTreeMap<u64, Result<Value, Refused>>,
    /// Who waits for a running call ([`Calls::wait`]).
    waiting: BTreeMap<u64, Sender<Result<Value, Refused>>>,
}

/// Hands out the answer of call `number` when dropped, a refusal when there is none: so a call that
/// panics or never runs is not waited for without end.
struct Reply {
    number: u64,
    answer: Option<Result<Value, Refused>>,
    answers: Arc<Mutex<Answers>>,
}

impl Reply {
    fn give(mut self, answer: Result<Value, Refused>) {
        self.answer = Some(answer);
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        let answer = self
            .answer
            .take()
            .unwrap_or_else(|| no_answer(Error::Failed));
        let mut answers = lock(&self.answers);
        answers.running.remove(&self.number);
        if let Some(waits) = answers.waiting.remove(&self.number) {
            let _ = waits.send(answer);
            return;
        }
        answers.done.insert(self.number, answer);
        while answers.done.len() > KEPT {
            answers.done.pop_first();
        }
    }
}

/// The refusal of a call that never got to its answer: [`Error::Logged`] when the log has why, else
/// [`Error::Failed`].
fn no_answer(error: fn(Fault) -> Error) -> Result<Value, Refused> {
    Err(Refused {
        error: error(Fault::other(NO_ANSWER)),
        reason: NO_ANSWER.into(),
    })
}

/// What `work` gives; `None`, and a log line, when it panics.
fn caught<T>(work: impl FnOnce() -> T) -> Option<T> {
    let done = catch_unwind(AssertUnwindSafe(work));
    if done.is_err() {
        log::error!("a call of the dictation panicked");
    }
    done.ok()
}

pub struct Calls {
    jobs: Option<Sender<Job>>,
    answers: Arc<Mutex<Answers>>,
    thread: Option<JoinHandle<()>>,
}

fn lock(answers: &Mutex<Answers>) -> MutexGuard<'_, Answers> {
    answers
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Calls {
    pub fn start() -> Result<Self> {
        let (jobs, inbox) = mpsc::channel::<Job>();
        let thread = thread::Builder::new()
            .name("toolcrab-dictation-calls".into())
            .spawn(move || {
                for job in inbox {
                    caught(job);
                }
            })?;
        Ok(Self {
            jobs: Some(jobs),
            answers: Arc::default(),
            thread: Some(thread),
        })
    }

    /// Queues `work`; its number, from 1. Work that panics or cannot be queued is answered with a
    /// refusal, and later calls still run.
    ///
    /// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
    pub fn submit(&self, work: impl FnOnce() -> Result<Value, Refused> + Send + 'static) -> u64 {
        let number = {
            let mut answers = lock(&self.answers);
            answers.next += 1;
            let number = answers.next;
            answers.running.insert(number);
            number
        };
        let reply = Reply {
            number,
            answer: None,
            answers: self.answers.clone(),
        };
        let queued = self.queue(move || {
            reply.give(caught(work).unwrap_or_else(|| no_answer(Error::Logged)));
        });
        if !queued {
            let answer = no_answer(Error::Logged);
            lock(&self.answers).done.insert(number, answer);
        }
        number
    }

    /// Queues `work`, whose answer nobody asks for.
    pub fn run(&self, work: impl FnOnce() + Send + 'static) {
        self.queue(work);
    }

    /// Whether `work` is queued; when it cannot be, the log says why.
    fn queue(&self, work: impl FnOnce() + Send + 'static) -> bool {
        let queued = self
            .jobs
            .as_ref()
            .is_some_and(|jobs| jobs.send(Box::new(work)).is_ok());
        if !queued {
            log::error!("the dictation's call thread has ended");
        }
        queued
    }

    /// The answer of call `number`, handed out once.
    pub fn answer(&self, number: u64) -> Answer {
        let mut answers = lock(&self.answers);
        if let Some(answer) = answers.done.remove(&number) {
            return Answer::Ready(answer);
        }
        if answers.running.contains(&number) {
            Answer::Running
        } else {
            Answer::Unknown
        }
    }

    /// Receives the answer of call `number` once it is there, however many calls end before it is
    /// read; [`Self::answer`] does not have it then. Disconnected for a call that
    /// [`Self::answer`] says is [`Answer::Unknown`].
    pub fn wait(&self, number: u64) -> Receiver<Result<Value, Refused>> {
        let (sender, receiver) = mpsc::channel();
        let mut answers = lock(&self.answers);
        if let Some(answer) = answers.done.remove(&number) {
            let _ = sender.send(answer);
        } else if answers.running.contains(&number) {
            answers.waiting.insert(number, sender);
        }
        receiver
    }
}

impl Drop for Calls {
    /// Runs what is queued, then ends the thread.
    fn drop(&mut self) {
        self.jobs = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::refusal_text;
    use serde_json::json;
    use std::sync::mpsc::channel;
    use toolcrab_core::testing::{capture_logs, logged_here};

    #[test]
    fn calls_run_in_order_and_each_answer_is_handed_out_once() {
        let calls = Calls::start().unwrap();
        let (gate, wait) = channel::<()>();
        let order = Arc::new(Mutex::new(Vec::new()));
        let first = {
            let order = order.clone();
            calls.submit(move || {
                wait.recv().unwrap();
                order.lock().unwrap().push(1);
                Ok(json!(1))
            })
        };
        let second = {
            let order = order.clone();
            calls.submit(move || {
                order.lock().unwrap().push(2);
                Err(refused())
            })
        };
        assert_eq!((first, second), (1, 2));
        assert_eq!(calls.answer(first), Answer::Running);
        assert_eq!(
            calls.answer(second),
            Answer::Running,
            "queued behind the first"
        );
        assert_eq!(calls.answer(3), Answer::Unknown);
        assert_eq!(calls.answer(0), Answer::Unknown);
        gate.send(()).unwrap();
        drop(calls_done(&calls, second));
        assert_eq!(*order.lock().unwrap(), [1, 2]);
        assert_eq!(calls.answer(first), Answer::Ready(Ok(json!(1))));
        assert_eq!(calls.answer(first), Answer::Unknown, "handed out once");
    }

    fn refused() -> Refused {
        Refused {
            error: Error::NoText,
            reason: "no".into(),
        }
    }

    #[test]
    fn a_wait_gets_the_answer_of_its_call_before_and_after_the_call_ends() {
        let calls = Calls::start().unwrap();
        let (gate, held) = channel::<()>();
        let early = calls.submit(move || {
            held.recv().unwrap();
            Err(refused())
        });
        let waits = calls.wait(early);
        assert!(waits.try_recv().is_err(), "it still runs");
        gate.send(()).unwrap();
        for n in 0..=KEPT as u64 {
            calls.submit(move || Ok(json!(n)));
        }
        let late = calls.submit(|| Ok(json!("late")));
        let after = calls.submit(|| Ok(json!("after")));
        calls_done(&calls, after).unwrap();
        assert_eq!(waits.recv(), Ok(Err(refused())), "kept past newer answers");
        assert_eq!(calls.answer(early), Answer::Unknown, "handed out once");
        assert_eq!(calls.wait(late).recv(), Ok(Ok(json!("late"))));
        assert_eq!(calls.answer(late), Answer::Unknown, "handed out once");
    }

    #[test]
    fn a_wait_for_an_unknown_call_ends_at_once() {
        let calls = Calls::start().unwrap();
        let taken = calls.submit(|| Ok(json!(1)));
        calls_done(&calls, taken).unwrap();
        for number in [0, taken, taken + 1] {
            assert!(calls.wait(number).recv().is_err(), "{number}");
        }
    }

    #[test]
    fn an_answer_nobody_waits_for_any_more_stops_no_later_call() {
        let calls = Calls::start().unwrap();
        let (gate, held) = channel::<()>();
        let left = calls.submit(move || {
            held.recv().unwrap();
            Ok(json!(1))
        });
        drop(calls.wait(left));
        gate.send(()).unwrap();
        let next = calls.submit(|| Ok(json!(2)));
        assert_eq!(calls_done(&calls, next), Ok(json!(2)));
    }

    /// Longer than any call here takes: a wait past it is one without end.
    const DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);

    #[test]
    fn a_call_that_panics_is_refused_and_the_next_ones_still_run() {
        let calls = Calls::start().unwrap();
        let (gate, held) = channel::<()>();
        let waited = calls.submit(move || {
            held.recv().unwrap();
            panic!("a test's panic")
        });
        let asked = calls.submit(|| panic!("a test's panic"));
        let waits = calls.wait(waited);
        gate.send(()).unwrap();
        assert_eq!(waits.recv_timeout(DEADLINE), Ok(no_answer(Error::Logged)));
        assert_eq!(calls_done(&calls, asked), no_answer(Error::Logged));
        assert_eq!(calls.answer(waited), Answer::Unknown, "it runs no more");
        calls.run(|| panic!("a test's panic"));
        let next = calls.submit(|| Ok(json!("next")));
        assert_eq!(
            calls.wait(next).recv_timeout(DEADLINE),
            Ok(Ok(json!("next")))
        );
    }

    #[test]
    fn a_call_that_cannot_be_queued_is_refused() {
        let (jobs, inbox) = channel::<Job>();
        let calls = Calls {
            jobs: Some(jobs),
            answers: Arc::default(),
            thread: None,
        };
        let left = calls.submit(|| Ok(json!("left in the queue")));
        let waits = calls.wait(left);
        assert_eq!(calls.answer(left), Answer::Running);
        drop(inbox);
        assert_eq!(waits.recv_timeout(DEADLINE), Ok(no_answer(Error::Failed)));
        let late = calls.submit(|| Ok(json!("too late")));
        assert_eq!(
            calls.wait(late).recv_timeout(DEADLINE),
            Ok(no_answer(Error::Logged))
        );
        assert_eq!(calls.answer(late), Answer::Unknown, "handed out once");
    }

    /// What the call thread logged so far.
    fn thread_lines(calls: &Calls) -> Vec<String> {
        let (sender, lines) = channel();
        calls.run(move || sender.send(logged_here()).unwrap());
        lines.recv_timeout(DEADLINE).unwrap()
    }

    /// The sentence a view shows for the refusal `answer`, and what is logged here meanwhile.
    fn told(answer: Result<Value, Refused>) -> (String, Vec<String>) {
        let refused = answer.unwrap_err();
        let before = logged_here().len();
        let text = refusal_text("en", &refused.error);
        (text, logged_here().split_off(before))
    }

    const DID_NOT_WORK: &str = "That did not work. Try again; the log says why.";

    #[test]
    fn a_call_that_panics_leaves_one_log_line_and_one_that_works_none() {
        capture_logs();
        let calls = Calls::start().unwrap();
        let works = calls.submit(|| Ok(json!(1)));
        assert_eq!(calls_done(&calls, works), Ok(json!(1)));
        assert_eq!(thread_lines(&calls), [""; 0]);

        let panicked = "a call of the dictation panicked";
        let (gate, held) = channel::<()>();
        let waited = calls.submit(move || {
            held.recv().unwrap();
            panic!("a test's panic")
        });
        let waits = calls.wait(waited);
        gate.send(()).unwrap();
        let answer = waits.recv_timeout(DEADLINE).unwrap();
        assert_eq!(answer.as_ref().unwrap_err().reason, NO_ANSWER);
        assert_eq!(told(answer), (DID_NOT_WORK.into(), vec![]));
        assert_eq!(thread_lines(&calls), [panicked]);

        let asked = calls.submit(|| panic!("a test's panic"));
        assert_eq!(
            told(calls_done(&calls, asked)),
            (DID_NOT_WORK.into(), vec![]),
            "the same when it is asked for"
        );
        assert_eq!(thread_lines(&calls), [panicked; 2]);
        calls.run(|| panic!("a test's panic"));
        assert_eq!(
            thread_lines(&calls),
            [panicked; 3],
            "nobody asks for that one"
        );
    }

    #[test]
    fn a_call_that_cannot_run_leaves_one_log_line() {
        capture_logs();
        let (jobs, inbox) = channel::<Job>();
        let calls = Calls {
            jobs: Some(jobs),
            answers: Arc::default(),
            thread: None,
        };
        let before = logged_here().len();
        let left = calls.submit(|| Ok(json!("left in the queue")));
        drop(inbox);
        assert_eq!(logged_here().len(), before);
        assert_eq!(
            told(calls_done(&calls, left)),
            (
                DID_NOT_WORK.into(),
                vec![format!("a change was refused: {NO_ANSWER}")]
            ),
            "nobody logged that one"
        );

        let before = logged_here().len();
        let late = calls.submit(|| Ok(json!("too late")));
        let answer = calls_done(&calls, late);
        assert_eq!(answer.as_ref().unwrap_err().reason, NO_ANSWER);
        assert_eq!(told(answer), (DID_NOT_WORK.into(), vec![]));
        let ended = "the dictation's call thread has ended";
        assert_eq!(logged_here().split_off(before), [ended]);
        calls.run(|| ());
        assert_eq!(logged_here().split_off(before), [ended; 2]);
    }

    #[test]
    fn a_shutdown_answers_what_is_queued_and_logs_nothing() {
        capture_logs();
        let calls = Calls::start().unwrap();
        let (gate, held) = channel::<()>();
        let first = calls.submit(move || {
            held.recv().unwrap();
            Ok(json!(1))
        });
        let stopped = calls.submit(|| {
            Err(Refused {
                error: Error::Stopped,
                reason: "stopped".into(),
            })
        });
        let (first, stopped) = (calls.wait(first), calls.wait(stopped));
        let (sender, lines) = channel();
        calls.run(move || sender.send(logged_here()).unwrap());
        let before = logged_here().len();
        gate.send(()).unwrap();
        drop(calls);
        assert_eq!(first.recv(), Ok(Ok(json!(1))));
        assert_eq!(
            told(stopped.recv().unwrap()),
            ("Dictation is not running yet.".into(), vec![])
        );
        assert_eq!(lines.recv().unwrap(), [""; 0]);
        assert_eq!(logged_here().len(), before);
    }

    fn calls_done(calls: &Calls, number: u64) -> Result<Value, Refused> {
        let deadline = std::time::Instant::now() + DEADLINE;
        loop {
            match calls.answer(number) {
                Answer::Ready(answer) => return answer,
                Answer::Running => assert!(std::time::Instant::now() < deadline),
                Answer::Unknown => panic!("call {number} is unknown"),
            }
            thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    fn only_the_newest_answers_are_kept() {
        let calls = Calls::start().unwrap();
        let numbers: Vec<u64> = (0..=KEPT as u64)
            .map(|n| calls.submit(move || Ok(json!(n))))
            .collect();
        let last = *numbers.last().unwrap();
        assert_eq!(calls_done(&calls, last), Ok(json!(KEPT as u64)));
        assert_eq!(
            calls.answer(numbers[0]),
            Answer::Unknown,
            "the oldest is dropped"
        );
        assert_eq!(calls.answer(numbers[1]), Answer::Ready(Ok(json!(1))));
    }

    #[test]
    fn dropping_runs_what_is_queued() {
        let calls = Calls::start().unwrap();
        let ran = Arc::new(Mutex::new(0));
        for _ in 0..3 {
            let ran = ran.clone();
            calls.run(move || *ran.lock().unwrap() += 1);
        }
        drop(calls);
        assert_eq!(*ran.lock().unwrap(), 3);
    }
}
