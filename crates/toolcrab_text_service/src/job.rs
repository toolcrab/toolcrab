//! A text-model run on a thread of its own: the thread, its cancel flag, the pieces of the
//! answer and its end as events, and the wait for the thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::prompt::RewriteError;

/// How long quitting waits for a run to stop after its cancel: one model step, or a prompt batch
/// on a fast CPU; a slower one may still be inside llama.cpp then ([`Job::end_within`]).
pub const QUIT_WAIT: Duration = Duration::from_secs(2);

/// What a run reports, from its own thread: every piece of the answer as it comes, then the end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Piece(String),
    /// The last event of the run.
    End(Result<String, RewriteError>),
}

/// A text-model run on a thread of its own. Dropped, it neither cancels nor waits: the run goes
/// on and still delivers its [`Event::End`].
#[derive(Debug)]
pub struct Job {
    cancel: Arc<AtomicBool>,
    thread: JoinHandle<()>,
    /// Disconnects when the thread's work is over.
    done: Receiver<()>,
}

impl Job {
    /// Starts `run` on a thread named `name`. `run` gets the piece callback and the cancel flag
    /// and gives the whole answer; every piece and then exactly one [`Event::End`] go to
    /// `on_event`, called on that thread.
    pub fn start(
        name: &str,
        run: impl FnOnce(&mut dyn FnMut(&str), &AtomicBool) -> Result<String, RewriteError>
        + Send
        + 'static,
        on_event: impl Fn(Event) + Send + 'static,
    ) -> std::io::Result<Job> {
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let (alive, done) = mpsc::channel::<()>();
        let thread = thread::Builder::new().name(name.into()).spawn(move || {
            let _alive = alive;
            let mut on_piece = |piece: &str| on_event(Event::Piece(piece.into()));
            let result = run(&mut on_piece, &flag);
            on_event(Event::End(result));
        })?;
        Ok(Job {
            cancel,
            thread,
            done,
        })
    }

    /// Asks the run to stop; it ends soon with [`RewriteError::Cancelled`].
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Whether [`Self::cancel`] was called.
    pub fn cancelling(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Cancels and waits for the thread.
    pub fn end(self) {
        self.cancel();
        let _ = self.thread.join();
    }

    /// Cancels and waits at most `within` for the thread ([`QUIT_WAIT`] when the app
    /// quits); whether it ended. A thread still running then is left to end on its own.
    pub fn end_within(self, within: Duration) -> bool {
        self.cancel();
        match self.done.recv_timeout(within) {
            Err(RecvTimeoutError::Timeout) => false,
            Ok(()) | Err(RecvTimeoutError::Disconnected) => {
                let _ = self.thread.join();
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAIT: Duration = Duration::from_secs(5);

    fn start(
        run: impl FnOnce(&mut dyn FnMut(&str), &AtomicBool) -> Result<String, RewriteError>
        + Send
        + 'static,
    ) -> (Job, Receiver<Event>) {
        let (tx, rx) = mpsc::channel();
        let job = Job::start("toolcrab-job-test", run, move |event| drop(tx.send(event)))
            .expect("the thread starts");
        (job, rx)
    }

    /// Waits for the run's events up to its end.
    fn events(rx: &Receiver<Event>) -> Vec<Event> {
        let mut events = Vec::new();
        while !matches!(events.last(), Some(Event::End(_))) {
            events.push(rx.recv_timeout(WAIT).expect("an event"));
        }
        events
    }

    /// Runs until cancelled.
    fn until_cancelled(
        _: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<String, RewriteError> {
        while !cancel.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(1));
        }
        Err(RewriteError::Cancelled)
    }

    #[test]
    fn the_pieces_arrive_in_order_before_the_end() {
        let (job, rx) = start(|on_piece, _| {
            on_piece("one ");
            on_piece("two");
            Ok("one two".into())
        });
        let got = events(&rx);
        job.end();
        assert_eq!(
            got,
            [
                Event::Piece("one ".into()),
                Event::Piece("two".into()),
                Event::End(Ok("one two".into())),
            ]
        );
    }

    #[test]
    fn exactly_one_end_carries_the_runs_result() {
        let (job, rx) = start(|on_piece, _| {
            on_piece("x");
            Err(RewriteError::NoModel)
        });
        job.end();
        let ends: Vec<Event> = rx
            .try_iter()
            .filter(|e| matches!(e, Event::End(_)))
            .collect();
        assert_eq!(ends, [Event::End(Err(RewriteError::NoModel))]);
    }

    #[test]
    fn a_cancel_reaches_the_run_through_the_flag() {
        let (job, rx) = start(until_cancelled);
        assert!(!job.cancelling());
        job.cancel();
        assert!(job.cancelling());
        assert_eq!(events(&rx), [Event::End(Err(RewriteError::Cancelled))]);
        job.end();
    }

    #[test]
    fn end_returns_after_the_thread_ended() {
        let finished = Arc::new(AtomicBool::new(false));
        let done = finished.clone();
        let (job, _rx) = start(move |on_piece, cancel| {
            let result = until_cancelled(on_piece, cancel);
            thread::sleep(Duration::from_millis(50));
            done.store(true, Ordering::SeqCst);
            result
        });
        job.end();
        assert!(finished.load(Ordering::SeqCst));
    }

    #[test]
    fn end_gives_up_after_its_bound_and_the_run_still_ends() {
        let (job, rx) = start(|_, cancel| {
            thread::sleep(Duration::from_millis(300));
            match cancel.load(Ordering::Relaxed) {
                true => Err(RewriteError::Cancelled),
                false => Ok("done".into()),
            }
        });
        let asked = std::time::Instant::now();
        assert!(
            !job.end_within(Duration::from_millis(20)),
            "still in its long step"
        );
        assert!(
            asked.elapsed() < Duration::from_millis(250),
            "did not wait for it"
        );
        assert_eq!(events(&rx), [Event::End(Err(RewriteError::Cancelled))]);
    }

    #[test]
    fn a_dropped_job_still_delivers_its_end() {
        let (job, rx) = start(|_, cancel| {
            thread::sleep(Duration::from_millis(20));
            match cancel.load(Ordering::Relaxed) {
                true => Err(RewriteError::Cancelled),
                false => Ok("done".into()),
            }
        });
        drop(job);
        assert_eq!(events(&rx), [Event::End(Ok("done".into()))]);
    }
}
