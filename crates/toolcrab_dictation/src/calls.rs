//! The thread `toolcrab-dictation-calls` runs the changing calls of
//! [`crate::service::DictationHandle`] in order, off the main thread: they wait for the controller,
//! and a start opens the microphone. A command answers at once with its call's number and is asked
//! again for the answer (`dictation.status --call`); the newest [`KEPT`] answers are kept.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

use anyhow::Result;
use serde_json::Value;

/// Finished answers kept for asking; an older one is dropped.
pub const KEPT: usize = 16;

type Job = Box<dyn FnOnce() + Send>;

/// What asking for a call's answer gives.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Ready(Result<Value, String>),
    Running,
    /// Never submitted, already asked for, or dropped as too old.
    Unknown,
}

#[derive(Default)]
struct Answers {
    next: u64,
    running: BTreeSet<u64>,
    done: BTreeMap<u64, Result<Value, String>>,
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
                    job();
                }
            })?;
        Ok(Self {
            jobs: Some(jobs),
            answers: Arc::default(),
            thread: Some(thread),
        })
    }

    /// Queues `work`; its number, from 1.
    pub fn submit(&self, work: impl FnOnce() -> Result<Value, String> + Send + 'static) -> u64 {
        let number = {
            let mut answers = lock(&self.answers);
            answers.next += 1;
            let number = answers.next;
            answers.running.insert(number);
            number
        };
        let answers = self.answers.clone();
        self.run(move || {
            let answer = work();
            let mut answers = lock(&answers);
            answers.running.remove(&number);
            answers.done.insert(number, answer);
            while answers.done.len() > KEPT {
                answers.done.pop_first();
            }
        });
        number
    }

    /// Queues `work`, whose answer nobody asks for.
    pub fn run(&self, work: impl FnOnce() + Send + 'static) {
        if let Some(jobs) = &self.jobs
            && jobs.send(Box::new(work)).is_err()
        {
            log::error!("the dictation's call thread has ended");
        }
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
    use serde_json::json;
    use std::sync::mpsc::channel;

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
                Err("no".into())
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

    fn calls_done(calls: &Calls, number: u64) -> Result<Value, String> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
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
