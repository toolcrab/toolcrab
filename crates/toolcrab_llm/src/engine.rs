//! The engine interface the text actions run on, its options and errors.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::ModelKind;

/// The context window, in tokens: prompt and answer together. A minute of dictation is about
/// 150 words, 200–400 tokens (Cyrillic takes more), so 8192 holds an instruction, several minutes
/// of text and the answer, while the KV cache stays a few hundred MB. Gemma 4 trains on more; a
/// larger window costs memory on every call.
pub const CONTEXT: usize = 8192;
/// The answer may run this many tokens past twice the user text (a prompt action writes headings
/// and lists around a short text).
pub const ANSWER_BASE: usize = 256;
/// An answer that does not restate the text ([`Options::restates`]) never runs longer, in tokens.
pub const ANSWER_CAP: usize = 2048;
const _: () = assert!(ANSWER_CAP * 2 < CONTEXT, "the cap leaves room for a prompt");

/// The most tokens an answer to a user text of `user_tokens` may take when it does not restate
/// the text: twice the text plus [`ANSWER_BASE`], at most [`ANSWER_CAP`].
pub fn answer_bound(user_tokens: usize) -> usize {
    grown(user_tokens).min(ANSWER_CAP)
}

fn grown(user_tokens: usize) -> usize {
    user_tokens.saturating_mul(2).saturating_add(ANSWER_BASE)
}

/// The answer bound of a prompt of `prompt_tokens` holding a user text of `user_tokens`, in a
/// context of `window` tokens; [`Error::TooLong`] when they do not fit. `opts.max_tokens` wins;
/// else an answer that restates the text ([`Options::restates`]) may take twice the text plus
/// [`ANSWER_BASE`], at most the room the prompt leaves in the window, and the text is refused
/// when that room is smaller than the text; any other answer takes [`answer_bound`].
pub fn fit(
    prompt_tokens: usize,
    user_tokens: usize,
    window: usize,
    opts: &Options,
) -> Result<usize> {
    let (bound, needs) = match opts.max_tokens {
        Some(max) => (max, max),
        None if opts.restates => {
            let room = window.saturating_sub(prompt_tokens);
            (grown(user_tokens).min(room), user_tokens)
        }
        None => {
            let bound = answer_bound(user_tokens);
            (bound, bound)
        }
    };
    check_fits(prompt_tokens, needs, window)?;
    Ok(bound)
}

/// [`Error::TooLong`] unless a prompt of `prompt_tokens` and an answer of `bound` fit in `window`.
pub(crate) fn check_fits(prompt_tokens: usize, bound: usize, window: usize) -> Result<()> {
    let tokens = prompt_tokens.saturating_add(bound);
    if tokens > window {
        return Err(Error::TooLong {
            tokens,
            limit: window,
        });
    }
    Ok(())
}

/// How an answer is generated. The defaults are deterministic: the same input gives the same
/// answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    /// 0 picks the likeliest token each step (greedy); above 0 samples at this temperature.
    pub temperature: f32,
    /// The seed of the sampling; unused when greedy.
    pub seed: u32,
    /// The answer bound in tokens; `None` takes the bound [`fit`] gives the user text.
    pub max_tokens: Option<usize>,
    /// The answer restates the whole text (a translation, a clean-up), so it is about as long as
    /// the text: its bound is the room the window has, not [`ANSWER_CAP`], and a text longer than
    /// that room is refused ([`Error::TooLong`]) before anything is generated.
    pub restates: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            temperature: 0.0,
            seed: 42,
            max_tokens: None,
            restates: false,
        }
    }
}

/// Why there is no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// No model file at this path.
    ModelMissing(PathBuf),
    /// The file is there but is no model the engine can load: unreadable, damaged, or of another
    /// format.
    ModelUnreadable { path: PathBuf, reason: String },
    /// Not enough memory for the model's context. A model that does not fit itself may be
    /// [`Error::ModelUnreadable`]: llama.cpp does not tell why a load failed.
    OutOfMemory,
    /// The shared memory budget refused the load ([`toolcrab_engine_kit::budget`]).
    NoRoom(toolcrab_engine_kit::NoRoom),
    /// The prompt and its answer bound need `tokens` of context; the window holds `limit`.
    TooLong { tokens: usize, limit: usize },
    /// The answer reached its bound before the model ended its turn; `partial` is the answer so
    /// far.
    Unfinished { partial: String },
    /// The cancel flag was set.
    Cancelled,
    /// The engine failed for another reason.
    Engine(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ModelMissing(path) => write!(f, "no model file at {}", path.display()),
            Self::ModelUnreadable { path, reason } => {
                write!(f, "cannot load the model {}: {reason}", path.display())
            }
            Self::OutOfMemory => f.write_str("not enough memory for the model"),
            Self::NoRoom(refused) => fmt::Display::fmt(refused, f),
            Self::TooLong { tokens, limit } => write!(
                f,
                "the text is too long: it needs {tokens} tokens, the model holds {limit}"
            ),
            Self::Unfinished { .. } => f.write_str("the answer was cut at its length limit"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Engine(why) => write!(f, "the text model failed: {why}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Loads models and generates answers.
pub trait Engine: Send + Sync {
    /// A loaded model; dropping it unloads the model.
    type Loaded: Send + Sync;

    fn load(&self, path: &Path, kind: ModelKind) -> Result<Self::Loaded>;

    /// The answer to `user` under the instruction `system`, cleaned (see
    /// [`crate::clean::clean`]). Calls `on_token` with each piece the answer grows by, as it is
    /// generated. Returns [`Error::Cancelled`] soon after `cancel` is set.
    fn generate(
        &self,
        model: &Self::Loaded,
        system: &str,
        user: &str,
        opts: &Options,
        on_token: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bound_grows_with_the_text_up_to_the_cap() {
        assert_eq!(answer_bound(0), ANSWER_BASE);
        assert_eq!(answer_bound(1), ANSWER_BASE + 2);
        assert_eq!(answer_bound(300), ANSWER_BASE + 600);
        let at_cap = (ANSWER_CAP - ANSWER_BASE) / 2;
        assert_eq!(answer_bound(at_cap), ANSWER_CAP);
        assert_eq!(answer_bound(at_cap + 1), ANSWER_CAP);
        assert_eq!(answer_bound(usize::MAX), ANSWER_CAP);
    }

    #[test]
    fn a_prompt_fits_up_to_the_last_token_of_the_window() {
        assert_eq!(check_fits(100, 200, 300), Ok(()));
        assert_eq!(check_fits(0, 0, 0), Ok(()));
        assert_eq!(
            check_fits(101, 200, 300),
            Err(Error::TooLong {
                tokens: 301,
                limit: 300
            })
        );
        assert!(check_fits(usize::MAX, 1, CONTEXT).is_err());
    }

    #[test]
    fn the_defaults_are_greedy() {
        let opts = Options::default();
        assert_eq!(opts.temperature, 0.0);
        assert_eq!(opts.max_tokens, None);
        assert!(!opts.restates);
    }

    const RESTATES: Options = Options {
        temperature: 0.0,
        seed: 42,
        max_tokens: None,
        restates: true,
    };

    #[test]
    fn a_restated_text_fits_while_the_room_holds_the_text() {
        let system = 300;
        let at_limit = (CONTEXT - system) / 2;
        let fits = |user: usize| fit(system + user, user, CONTEXT, &RESTATES);
        let cases = [
            ("empty", 0, Ok(ANSWER_BASE)),
            ("middle", 1000, Ok(2 * 1000 + ANSWER_BASE)),
            (
                "one below",
                at_limit - 1,
                Ok(CONTEXT - system - at_limit + 1),
            ),
            ("at the limit", at_limit, Ok(at_limit)),
            (
                "one above",
                at_limit + 1,
                Err(Error::TooLong {
                    tokens: system + 2 * (at_limit + 1),
                    limit: CONTEXT,
                }),
            ),
        ];
        for (name, user, want) in cases {
            assert_eq!(fits(user), want, "{name}");
        }
        assert!(
            fits(1500 * 4 / 3).is_ok_and(|bound| bound > 1500 * 4 / 3 * 3 / 2),
            "1,500 English words get room for a translation half as long again"
        );
        assert!(fit(CONTEXT + 1, 0, CONTEXT, &RESTATES).is_err(), "no room");
    }

    #[test]
    fn an_answer_of_unknown_length_keeps_the_cap() {
        let at_cap = (ANSWER_CAP - ANSWER_BASE) / 2;
        let opts = Options::default();
        assert_eq!(fit(100 + at_cap, at_cap, CONTEXT, &opts), Ok(ANSWER_CAP));
        assert_eq!(fit(4000, 3900, CONTEXT, &opts), Ok(ANSWER_CAP));
        assert_eq!(
            fit(CONTEXT - ANSWER_CAP + 1, 3900, CONTEXT, &opts),
            Err(Error::TooLong {
                tokens: CONTEXT + 1,
                limit: CONTEXT
            })
        );
        let max = Options {
            max_tokens: Some(5),
            ..RESTATES
        };
        assert_eq!(fit(10, 1000, 15, &max), Ok(5), "max_tokens wins");
        assert!(fit(11, 1000, 15, &max).is_err());
    }
}
