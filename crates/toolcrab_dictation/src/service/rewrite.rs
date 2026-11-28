//! The language model that rewrites a dictation's text for a text action (`actions`): the
//! engine behind `Rewriter`, the language hint of an instruction and the message the model gets.

use std::fmt;
use std::sync::atomic::AtomicBool;

use super::dictation::{Chunk, Dictation};

/// A local language model. Called on a thread of its own, one call at a time.
pub trait Rewriter: Send + Sync {
    /// Rewrites `user` as `system` instructs, blocking until done; each piece of the answer goes
    /// to `on_piece` as it comes, the whole answer is returned. Gives
    /// `RewriteError::Cancelled` soon after `cancel` is set.
    fn rewrite(
        &self,
        system: &str,
        user: &str,
        on_piece: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<String, RewriteError>;

    /// Whether a call can run now; cheap, asked at every snapshot.
    fn ready(&self) -> RewriterState;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RewriterState {
    /// No model on this machine: the text actions are not offered.
    #[default]
    Absent,
    Ready,
}

/// Why a rewrite gave no text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RewriteError {
    /// The model is not there.
    NoModel,
    /// The text and the instruction do not fit the model's context.
    TooLong,
    /// `cancel` was set.
    Cancelled,
    /// The model answered nothing but whitespace.
    Empty,
    /// The engine failed; its reason.
    Failed(String),
}

impl fmt::Display for RewriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoModel => f.write_str("the language model is not there"),
            Self::TooLong => f.write_str("the text is too long for the language model"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Empty => f.write_str("the language model gave no text"),
            Self::Failed(why) => write!(f, "the language model failed: {why}"),
        }
    }
}

impl std::error::Error for RewriteError {}

/// The engine until a real one is wired: never ready.
pub struct NoRewriter;

impl Rewriter for NoRewriter {
    fn rewrite(
        &self,
        _: &str,
        _: &str,
        _: &mut dyn FnMut(&str),
        _: &AtomicBool,
    ) -> Result<String, RewriteError> {
        Err(RewriteError::NoModel)
    }

    fn ready(&self) -> RewriterState {
        RewriterState::Absent
    }
}

/// The placeholder in an instruction for the dictation's language (`fill`).
pub const LANG: &str = "{LANG}";
/// What `LANG` becomes when the dictation has no spoken words.
pub const UNKNOWN_LANGUAGE: &str = "the language of the transcript";

/// The English name of each language `toolcrab_speech::languages::LANGUAGES` offers.
const ENGLISH_NAMES: &[(&str, &str)] = &[
    ("es", "Spanish"),
    ("it", "Italian"),
    ("en", "English"),
    ("pt", "Portuguese"),
    ("de", "German"),
    ("ja", "Japanese"),
    ("ru", "Russian"),
    ("pl", "Polish"),
    ("fr", "French"),
    ("ca", "Catalan"),
    ("nl", "Dutch"),
    ("id", "Indonesian"),
    ("tr", "Turkish"),
    ("ms", "Malay"),
    ("uk", "Ukrainian"),
    ("sv", "Swedish"),
    ("vi", "Vietnamese"),
    ("no", "Norwegian"),
    ("fi", "Finnish"),
    ("th", "Thai"),
    ("ko", "Korean"),
    ("ro", "Romanian"),
    ("sk", "Slovak"),
    ("tl", "Tagalog"),
    ("hr", "Croatian"),
    ("da", "Danish"),
    ("cs", "Czech"),
    ("ar", "Arabic"),
    ("bg", "Bulgarian"),
    ("el", "Greek"),
    ("gl", "Galician"),
    ("zh", "Chinese"),
    ("mk", "Macedonian"),
    ("ta", "Tamil"),
    ("bs", "Bosnian"),
    ("hu", "Hungarian"),
    ("ur", "Urdu"),
    ("et", "Estonian"),
    ("hi", "Hindi"),
    ("sl", "Slovenian"),
    ("lv", "Latvian"),
    ("az", "Azerbaijani"),
    ("sr", "Serbian"),
    ("he", "Hebrew"),
];

/// The English name of Whisper language `code`; the code itself for one not offered.
pub fn english_name(code: &str) -> &str {
    ENGLISH_NAMES
        .iter()
        .find(|(known, _)| *known == code)
        .map_or(code, |(_, name)| name)
}

/// The language of most speech by duration among the chunks whose words are in the text; the
/// first one heard wins a tie. `None` without such chunks.
pub fn main_language(chunks: &[Chunk]) -> Option<&str> {
    let mut spoken: Vec<(&str, u64)> = Vec::new();
    for chunk in chunks.iter().filter(|c| c.mark.is_none()) {
        let length = u64::from(chunk.end.saturating_sub(chunk.start));
        match spoken.iter_mut().find(|(lang, _)| *lang == chunk.lang) {
            Some((_, total)) => *total += length,
            None => spoken.push((&chunk.lang, length)),
        }
    }
    let longest = spoken.iter().map(|(_, total)| *total).max()?;
    spoken
        .into_iter()
        .find(|(_, total)| *total == longest)
        .map(|(lang, _)| lang)
}

/// `instruction` with every `LANG` replaced by the English name of `d`'s main language
/// (`UNKNOWN_LANGUAGE` without one).
pub fn fill(instruction: &str, d: &Dictation) -> String {
    let name = main_language(&d.chunks).map_or(UNKNOWN_LANGUAGE, english_name);
    instruction.trim().replace(LANG, name)
}

/// The user message of a rewrite of `text`.
pub fn message(text: &str) -> String {
    format!("<text>\n{text}\n</text>")
}

#[cfg(test)]
pub(crate) mod fake {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    use super::*;
    use crate::service::Clock;

    /// One step of a scripted answer.
    #[derive(Debug, Clone)]
    pub(crate) enum Step {
        Piece(&'static str),
        /// Waits until the clock is this many ms past the call's start; a cancel ends it.
        Until(u64),
    }

    /// The answer of one call: its steps, then its end.
    #[derive(Debug, Clone)]
    pub(crate) struct Answer {
        pub(crate) steps: Vec<Step>,
        pub(crate) end: Result<String, RewriteError>,
    }

    impl Answer {
        pub(crate) fn text(text: &str) -> Self {
            Self {
                steps: Vec::new(),
                end: Ok(text.into()),
            }
        }
    }

    #[derive(Default)]
    pub(crate) struct Script {
        pub(crate) answers: Mutex<VecDeque<Answer>>,
        /// `(system, user)` of each call.
        pub(crate) calls: Mutex<Vec<(String, String)>>,
        /// The call waits in an `Until`.
        pub(crate) waiting: AtomicBool,
        /// Pieces given, over all calls.
        pub(crate) pieces: AtomicUsize,
        pub(crate) state: Mutex<RewriterState>,
    }

    /// A rewriter that answers each call with the next scripted `Answer`; without one, the
    /// user message's text upper-cased.
    pub(crate) struct FakeRewriter {
        pub(crate) script: Arc<Script>,
        pub(crate) clock: Arc<dyn Clock>,
    }

    impl Rewriter for FakeRewriter {
        fn rewrite(
            &self,
            system: &str,
            user: &str,
            on_piece: &mut dyn FnMut(&str),
            cancel: &AtomicBool,
        ) -> Result<String, RewriteError> {
            self.script
                .calls
                .lock()
                .unwrap()
                .push((system.into(), user.into()));
            let answer = self.script.answers.lock().unwrap().pop_front();
            let answer = answer.unwrap_or_else(|| {
                let text = user.trim_start_matches("<text>\n");
                Answer::text(&text.trim_end_matches("\n</text>").to_uppercase())
            });
            let start = self.clock.now_ms();
            for step in answer.steps {
                match step {
                    Step::Piece(piece) => {
                        on_piece(piece);
                        self.script.pieces.fetch_add(1, Ordering::SeqCst);
                    }
                    Step::Until(ms) => {
                        self.script.waiting.store(true, Ordering::SeqCst);
                        while self.clock.now_ms() < start + ms && !cancel.load(Ordering::SeqCst) {
                            thread::sleep(Duration::from_millis(1));
                        }
                        self.script.waiting.store(false, Ordering::SeqCst);
                    }
                }
                if cancel.load(Ordering::SeqCst) {
                    return Err(RewriteError::Cancelled);
                }
            }
            answer.end
        }

        fn ready(&self) -> RewriterState {
            *self.script.state.lock().unwrap()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::dictation::tests::{chunk, in_state};
    use crate::service::dictation::{Mark, State};
    use toolcrab_speech::languages::LANGUAGES;

    fn spoken(start: u32, end: u32, lang: &str) -> Chunk {
        Chunk {
            lang: lang.into(),
            ..chunk(start, end, "words")
        }
    }

    #[test]
    fn every_offered_language_has_an_english_name() {
        for language in LANGUAGES {
            let name = english_name(language.code);
            assert_ne!(name, language.code, "{}", language.code);
            assert!(name.chars().next().unwrap().is_ascii_uppercase());
        }
        assert_eq!(
            ENGLISH_NAMES.len(),
            LANGUAGES.len(),
            "no name for a language not offered"
        );
        assert_eq!(english_name("uk"), "Ukrainian");
        assert_eq!(english_name("xx"), "xx", "unknown: the code");
    }

    #[test]
    fn the_main_language_is_the_most_speech_by_duration_not_by_chunk_count() {
        assert_eq!(main_language(&[]), None);
        let chunks = [
            spoken(0, 100, "en"),
            spoken(100, 200, "en"),
            spoken(200, 450, "uk"),
        ];
        assert_eq!(main_language(&chunks), Some("uk"), "250 against 200");
        let even = [spoken(0, 100, "ru"), spoken(100, 200, "en")];
        assert_eq!(main_language(&even), Some("ru"), "a tie: the first heard");
        let mut said = spoken(0, 1_000, "en");
        said.mark = Some(Mark::Deleted);
        let marked = [said, spoken(1_000, 1_010, "de")];
        assert_eq!(main_language(&marked), Some("de"), "words not in the text");
        let mut only_marked = spoken(0, 10, "en");
        only_marked.mark = Some(Mark::Deleted);
        assert_eq!(main_language(&[only_marked]), None);
    }

    #[test]
    fn the_placeholder_takes_the_main_language_and_an_instruction_without_it_stays() {
        let mut d = in_state(State::Done);
        assert_eq!(
            fill("In {LANG}. Write {LANG}.", &d),
            format!("In {UNKNOWN_LANGUAGE}. Write {UNKNOWN_LANGUAGE}.")
        );
        d.chunks = vec![spoken(0, 10, "en"), spoken(10, 100, "uk")];
        assert_eq!(
            fill("  In {LANG}. Write {LANG}.\n", &d),
            "In Ukrainian. Write Ukrainian."
        );
        assert_eq!(fill("Make it short.", &d), "Make it short.");
        assert_eq!(fill("{lang} {LANG", &d), "{lang} {LANG", "exact only");
        assert_eq!(message("Hi."), "<text>\nHi.\n</text>");
    }
}
