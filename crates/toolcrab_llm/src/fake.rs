//! A scripted engine for the tests of other crates: answers, failures and delays without a model.
//! It measures texts in words, one token each, and bounds its answers as `engine::fit` does: each
//! piece of a reply is one token.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crate::ModelKind;
use crate::clean::Stream;
use crate::engine::{CONTEXT, Engine, Error, Options, Result, fit};

/// Waits for a duration; a test clock moves its time instead of sleeping.
pub trait Clock: Send + Sync {
    fn sleep(&self, duration: Duration);
}

/// Sleeps for real.
#[derive(Debug, Default, Clone, Copy)]
pub struct RealClock;

impl Clock for RealClock {
    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// What one `generate` call does.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    /// Streams these output pieces, as the model would write them (markers included), one per
    /// `token_delay`.
    Pieces(Vec<String>),
    /// Fails with this error before any piece.
    Fail(Error),
}

impl Reply {
    /// `text` streamed word by word, each word with the space before it.
    pub fn text(text: &str) -> Self {
        let mut pieces = Vec::new();
        let mut start = 0;
        for (i, c) in text.char_indices().skip(1) {
            if c.is_whitespace() && !text[..i].ends_with(char::is_whitespace) {
                pieces.push(text[start..i].to_owned());
                start = i;
            }
        }
        if start < text.len() {
            pieces.push(text[start..].to_owned());
        }
        Self::Pieces(pieces)
    }
}

/// One `generate` call as the fake saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub kind: ModelKind,
    pub system: String,
    pub user: String,
    /// The call's `Options::restates`.
    pub restates: bool,
}

/// A model loaded by `FakeEngine`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeLoaded {
    pub path: PathBuf,
    pub kind: ModelKind,
}

#[derive(Debug, Default)]
struct State {
    replies: VecDeque<Reply>,
    load_failures: VecDeque<Error>,
    calls: Vec<Call>,
    loads: usize,
}

/// An `Engine` that plays scripted replies in order.
pub struct FakeEngine {
    clock: Arc<dyn Clock>,
    load_delay: Duration,
    token_delay: Duration,
    window: usize,
    state: Mutex<State>,
}

impl FakeEngine {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            load_delay: Duration::ZERO,
            token_delay: Duration::ZERO,
            window: CONTEXT,
            state: Mutex::default(),
        }
    }

    /// Each load waits this long on the clock.
    pub fn with_load_delay(mut self, delay: Duration) -> Self {
        self.load_delay = delay;
        self
    }

    /// Each piece of a reply waits this long on the clock.
    pub fn with_token_delay(mut self, delay: Duration) -> Self {
        self.token_delay = delay;
        self
    }

    /// The context window, in words; `CONTEXT` by default.
    pub fn with_window(mut self, words: usize) -> Self {
        self.window = words;
        self
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Queues the reply of a later `generate`.
    pub fn reply(&self, reply: Reply) {
        self.state().replies.push_back(reply);
    }

    /// The next load fails with `error`.
    pub fn fail_next_load(&self, error: Error) {
        self.state().load_failures.push_back(error);
    }

    /// The `generate` calls so far.
    pub fn calls(&self) -> Vec<Call> {
        self.state().calls.clone()
    }

    /// The successful loads so far.
    pub fn loads(&self) -> usize {
        self.state().loads
    }
}

impl std::fmt::Debug for FakeEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeEngine")
            .field("state", &*self.state())
            .finish_non_exhaustive()
    }
}

impl Engine for FakeEngine {
    type Loaded = FakeLoaded;

    fn load(&self, path: &Path, kind: ModelKind) -> Result<FakeLoaded> {
        self.clock.sleep(self.load_delay);
        let mut state = self.state();
        if let Some(error) = state.load_failures.pop_front() {
            return Err(error);
        }
        state.loads += 1;
        Ok(FakeLoaded {
            path: path.to_owned(),
            kind,
        })
    }

    fn generate(
        &self,
        model: &FakeLoaded,
        system: &str,
        user: &str,
        opts: &Options,
        on_token: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<String> {
        let reply = {
            let mut state = self.state();
            state.calls.push(Call {
                kind: model.kind,
                system: system.to_owned(),
                user: user.to_owned(),
                restates: opts.restates,
            });
            state.replies.pop_front()
        };
        let pieces = match reply {
            Some(Reply::Pieces(pieces)) => pieces,
            Some(Reply::Fail(error)) => return Err(error),
            None => return Err(Error::Engine("no scripted reply".into())),
        };
        let words = |text: &str| text.split_whitespace().count();
        let bound = fit(words(system) + words(user), words(user), self.window, opts)?;
        let mut stream = Stream::default();
        for (i, piece) in pieces.iter().enumerate() {
            if i >= bound {
                return Err(Error::Unfinished {
                    partial: stream.answer(),
                });
            }
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            self.clock.sleep(self.token_delay);
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            if let Some(grown) = stream.push(piece) {
                on_token(&grown);
            }
        }
        Ok(stream.answer())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs after each sleep with the time slept so far.
    type Hook = Box<dyn Fn(Duration) + Send>;

    /// Moves its time by each sleep and runs a hook after it.
    #[derive(Default)]
    struct TestClock {
        slept: Mutex<Duration>,
        after: Mutex<Option<Hook>>,
    }

    impl Clock for TestClock {
        fn sleep(&self, duration: Duration) {
            let now = {
                let mut slept = self.slept.lock().unwrap();
                *slept += duration;
                *slept
            };
            if let Some(after) = &*self.after.lock().unwrap() {
                after(now);
            }
        }
    }

    fn setup() -> (Arc<TestClock>, FakeEngine) {
        let clock = Arc::new(TestClock::default());
        let engine = FakeEngine::new(clock.clone()).with_token_delay(Duration::from_millis(10));
        (clock, engine)
    }

    fn run(engine: &FakeEngine, cancel: &AtomicBool) -> (Vec<String>, Result<String>) {
        let model = engine
            .load(Path::new("m.gguf"), ModelKind::Gemma4E4b)
            .unwrap();
        let mut shown = Vec::new();
        let answer = engine.generate(
            &model,
            "sys",
            "user",
            &Options::default(),
            &mut |piece| shown.push(piece.to_owned()),
            cancel,
        );
        (shown, answer)
    }

    #[test]
    fn text_streams_word_by_word() {
        assert_eq!(
            Reply::text("Hello  big world"),
            Reply::Pieces(vec!["Hello".into(), "  big".into(), " world".into()])
        );
        assert_eq!(Reply::text(""), Reply::Pieces(vec![]));
        assert_eq!(Reply::text("one"), Reply::Pieces(vec!["one".into()]));
    }

    #[test]
    fn replies_play_in_order_and_record_the_calls() {
        let (clock, engine) = setup();
        engine.reply(Reply::text("first answer"));
        engine.reply(Reply::text("second"));
        let (shown, answer) = run(&engine, &AtomicBool::new(false));
        assert_eq!(shown, ["first", " answer"]);
        assert_eq!(answer, Ok("first answer".into()));
        assert_eq!(run(&engine, &AtomicBool::new(false)).1, Ok("second".into()));
        assert_eq!(
            run(&engine, &AtomicBool::new(false)).1,
            Err(Error::Engine("no scripted reply".into()))
        );
        assert_eq!(*clock.slept.lock().unwrap(), Duration::from_millis(30));
        assert_eq!(engine.loads(), 3);
        let calls = engine.calls();
        assert_eq!(calls.len(), 3);
        assert_eq!(
            calls[0],
            Call {
                kind: ModelKind::Gemma4E4b,
                system: "sys".into(),
                user: "user".into(),
                restates: false,
            }
        );
    }

    #[test]
    fn markers_in_a_reply_are_cleaned_like_the_real_output() {
        let (_, engine) = setup();
        engine.reply(Reply::Pieces(vec![
            "<|channel>thought\nhm<channel|>".into(),
            "Done.".into(),
            "<turn|>".into(),
        ]));
        let (shown, answer) = run(&engine, &AtomicBool::new(false));
        assert_eq!(shown, ["Done."]);
        assert_eq!(answer, Ok("Done.".into()));
    }

    #[test]
    fn a_failure_is_returned_without_pieces() {
        let (_, engine) = setup();
        engine.reply(Reply::Fail(Error::OutOfMemory));
        let (shown, answer) = run(&engine, &AtomicBool::new(false));
        assert!(shown.is_empty());
        assert_eq!(answer, Err(Error::OutOfMemory));
    }

    #[test]
    fn cancel_during_a_delay_stops_before_the_next_piece() {
        let (clock, engine) = setup();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        *clock.after.lock().unwrap() = Some(Box::new(move |now| {
            if now >= Duration::from_millis(20) {
                flag.store(true, Ordering::Relaxed);
            }
        }));
        engine.reply(Reply::text("a b c d"));
        let (shown, answer) = run(&engine, &cancel);
        assert_eq!(shown, ["a"]);
        assert_eq!(answer, Err(Error::Cancelled));
    }

    #[test]
    fn a_cancel_set_before_the_call_shows_nothing() {
        let (_, engine) = setup();
        engine.reply(Reply::text("a b"));
        let (shown, answer) = run(&engine, &AtomicBool::new(true));
        assert!(shown.is_empty());
        assert_eq!(answer, Err(Error::Cancelled));
    }

    #[test]
    fn the_token_bound_cuts_the_answer() {
        let (_, engine) = setup();
        engine.reply(Reply::text("a b c"));
        let model = engine.load(Path::new("m"), ModelKind::Gemma4E2b).unwrap();
        let opts = Options {
            max_tokens: Some(2),
            ..Options::default()
        };
        let answer = engine.generate(&model, "", "", &opts, &mut |_| {}, &AtomicBool::new(false));
        assert_eq!(
            answer,
            Err(Error::Unfinished {
                partial: "a b".into()
            })
        );
    }

    #[test]
    fn a_restated_text_is_bounded_by_the_room_and_refused_past_it() {
        let (_, engine) = setup();
        let engine = engine.with_window(10);
        let model = engine.load(Path::new("m"), ModelKind::Gemma4E2b).unwrap();
        let opts = Options {
            restates: true,
            ..Options::default()
        };
        let generate = |user: &str, reply: &str| {
            engine.reply(Reply::text(reply));
            engine.generate(
                &model,
                "sys",
                user,
                &opts,
                &mut |_| {},
                &AtomicBool::new(false),
            )
        };
        assert_eq!(generate("a b c", "x y z"), Ok("x y z".into()));
        assert_eq!(
            generate("a b c", "v w x y z t u"),
            Err(Error::Unfinished {
                partial: "v w x y z t".into()
            }),
            "the room of 6 cuts it"
        );
        let mut shown = 0;
        engine.reply(Reply::text("never"));
        let refused = engine.generate(
            &model,
            "sys",
            "a b c d e",
            &opts,
            &mut |_| shown += 1,
            &AtomicBool::new(false),
        );
        assert_eq!(
            refused,
            Err(Error::TooLong {
                tokens: 11,
                limit: 10
            })
        );
        assert_eq!(shown, 0, "refused before any piece");
    }

    #[test]
    fn a_failed_load_counts_no_load_and_the_next_one_works() {
        let (clock, engine) = setup();
        let engine = engine.with_load_delay(Duration::from_secs(2));
        let missing = Error::ModelMissing("x.gguf".into());
        engine.fail_next_load(missing.clone());
        assert_eq!(
            engine.load(Path::new("x.gguf"), ModelKind::Gemma4_12b),
            Err(missing)
        );
        assert_eq!(engine.loads(), 0);
        assert_eq!(
            engine.load(Path::new("x.gguf"), ModelKind::Gemma4_12b),
            Ok(FakeLoaded {
                path: "x.gguf".into(),
                kind: ModelKind::Gemma4_12b
            })
        );
        assert_eq!(engine.loads(), 1);
        assert_eq!(*clock.slept.lock().unwrap(), Duration::from_secs(4));
    }
}
