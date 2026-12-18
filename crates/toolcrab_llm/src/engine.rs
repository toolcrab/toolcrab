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
/// The answer never runs longer, in tokens.
pub const ANSWER_CAP: usize = 2048;
const _: () = assert!(ANSWER_CAP * 2 < CONTEXT, "the cap leaves room for a prompt");

/// The most tokens an answer to a user text of `user_tokens` may take.
pub fn answer_bound(user_tokens: usize) -> usize {
    user_tokens
        .saturating_mul(2)
        .saturating_add(ANSWER_BASE)
        .min(ANSWER_CAP)
}

/// `Error::TooLong` unless a prompt of `prompt_tokens` and an answer of `bound` fit in `window`.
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
    /// The answer bound in tokens; `None` takes `answer_bound` of the user text.
    pub max_tokens: Option<usize>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            temperature: 0.0,
            seed: 42,
            max_tokens: None,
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
    /// Not enough memory for the model or its context.
    OutOfMemory,
    /// The shared memory budget refused the load (`toolcrab_engine_kit::budget`).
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

    /// Loads the model file at `path`, a model of `kind`.
    fn load(&self, path: &Path, kind: ModelKind) -> Result<Self::Loaded>;

    /// The answer to `user` under the instruction `system`, cleaned (see `clean`). Calls
    /// `on_token` with each piece the answer grows by, as it is generated. Returns
    /// `Error::Cancelled` soon after `cancel` is set.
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
    }
}
