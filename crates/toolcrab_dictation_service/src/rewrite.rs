//! The language model that rewrites a dictation's text for a text action ([`crate::actions`]): the
//! engine behind [`Rewriter`] and the language of a dictation for the instruction; the filling and
//! the message the model gets are [`toolcrab_text_service::prompt`]'s.

use std::sync::atomic::{AtomicBool, Ordering};

use toolcrab_llm::Options;
use toolcrab_text_service::prompt;
pub use toolcrab_text_service::prompt::{
    LANG, RewriteError, TARGET, UNKNOWN_LANGUAGE, english_name, language_name, message,
    rewrite_error,
};
use toolcrab_text_service::service::TextService;

use super::dictation::{Chunk, Dictation};

/// A local language model. Called on a thread of its own, one call at a time.
pub trait Rewriter: Send + Sync {
    /// Rewrites `user` as `system` instructs, generated with `opts`, blocking until done; each
    /// piece of the answer goes to `on_piece` as it comes, the whole answer is returned. Gives
    /// [`RewriteError::Cancelled`] soon after `cancel` is set.
    fn rewrite(
        &self,
        system: &str,
        user: &str,
        opts: &Options,
        on_piece: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<String, RewriteError>;

    /// Whether a call can run now; cheap, asked at every snapshot.
    fn ready(&self) -> RewriterState;

    /// Whether the file of the chosen text model is there and complete; the service tells it
    /// at its start and after each change. An engine without such a file ignores it.
    fn model_present(&self, _present: bool) {}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RewriterState {
    /// No model on this machine: the text actions are not offered.
    #[default]
    Absent,
    Ready,
}

/// An engine that is never ready.
pub struct NoRewriter;

impl Rewriter for NoRewriter {
    fn rewrite(
        &self,
        _: &str,
        _: &str,
        _: &Options,
        _: &mut dyn FnMut(&str),
        _: &AtomicBool,
    ) -> Result<String, RewriteError> {
        Err(RewriteError::NoModel)
    }

    fn ready(&self) -> RewriterState {
        RewriterState::Absent
    }
}

/// The rewriter over the text model of a [`TextService`]: ready while the chosen model's file is
/// there, as [`Rewriter::model_present`] was last told.
pub struct ModelRewriter {
    service: TextService,
    present: AtomicBool,
}

impl ModelRewriter {
    /// Not ready until [`model_present(true)`](Rewriter::model_present).
    pub fn new(service: TextService) -> Self {
        Self {
            service,
            present: AtomicBool::new(false),
        }
    }
}

impl Rewriter for ModelRewriter {
    fn rewrite(
        &self,
        system: &str,
        user: &str,
        opts: &Options,
        on_piece: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<String, RewriteError> {
        self.service.run(system, user, opts, on_piece, cancel)
    }

    fn ready(&self) -> RewriterState {
        if self.present.load(Ordering::Acquire) {
            RewriterState::Ready
        } else {
            RewriterState::Absent
        }
    }

    fn model_present(&self, present: bool) {
        self.present.store(present, Ordering::Release);
    }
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

/// The code the language of `d`'s text is tagged with: [`Dictation::text_lang`], else the main
/// language of its chunks; not checked against the text.
pub fn tagged_language(d: &Dictation) -> Option<&str> {
    d.text_lang.as_deref().or_else(|| main_language(&d.chunks))
}

/// [`tagged_language`] of `d` when it is an offered language and more than half of the letters of
/// the text are in its scripts, else `None`.
pub fn source_language(d: &Dictation) -> Option<&str> {
    prompt::source_language(tagged_language(d), &d.text)
}

/// `instruction` with every [`LANG`] replaced by the English name of [`source_language`] of `d`
/// ([`UNKNOWN_LANGUAGE`] without one) and, with a `target` code, every [`TARGET`] by its English
/// name.
pub fn fill(instruction: &str, d: &Dictation, target: Option<&str>) -> String {
    prompt::fill(instruction, source_language(d), target)
}

#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "with `test-support` alone no answer is scripted in steps; only the tests of this crate do that"
    )
)]
pub mod fake {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    use super::*;
    use crate::Clock;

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
    pub struct Script {
        pub(crate) answers: Mutex<VecDeque<Answer>>,
        /// `(system, user)` of each call.
        pub calls: Mutex<Vec<(String, String)>>,
        /// The call waits in an `Until`.
        pub(crate) waiting: AtomicBool,
        /// Pieces given, over all calls.
        pub(crate) pieces: AtomicUsize,
        pub state: Mutex<RewriterState>,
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
            _: &Options,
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
    use crate::dictation::{Mark, State};
    use crate::testing::{chunk, in_state};
    use icu_properties::props::Script;
    use toolcrab_speech::languages::LANGUAGES;
    use toolcrab_text_service::prompt::ENGLISH_NAMES;

    fn spoken(start: u32, end: u32, lang: &str) -> Chunk {
        Chunk {
            lang: lang.into(),
            ..chunk(start, end, "words")
        }
    }

    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use toolcrab_llm::{Error as LlmError, ModelKind};

    use crate::holder::{Held, TextHolder};
    use crate::text_model::Keep;
    use std::sync::Arc;
    use toolcrab_fetch::testing::FakeFetch;
    use toolcrab_text_service::service::Parts;

    /// A holder that gives each piece, then the scripted end, and notes what it was asked.
    #[derive(Default)]
    struct ScriptedHolder {
        end: Mutex<Option<Result<String, LlmError>>>,
        asked: Mutex<Vec<(String, String, bool)>>,
    }

    impl TextHolder for ScriptedHolder {
        fn run(
            &self,
            system: &str,
            user: &str,
            _: &Options,
            on_token: &mut dyn FnMut(&str),
            cancel: &AtomicBool,
        ) -> Result<String, LlmError> {
            let cancelled = cancel.load(Ordering::SeqCst);
            self.asked
                .lock()
                .unwrap()
                .push((system.into(), user.into(), cancelled));
            on_token("Pi");
            on_token("ece");
            self.end.lock().unwrap().take().unwrap()
        }

        fn state(&self) -> Held {
            Held::default()
        }

        fn configure(&self, _: ModelKind, _: PathBuf, _: Keep) {}

        fn without(&self, _: &Path, then: &mut dyn FnMut()) {
            then();
        }

        fn on_change(&self, _: Box<dyn Fn() + Send + Sync>) {}
    }

    /// A started service whose model in memory is `holder`.
    fn service(holder: Arc<ScriptedHolder>) -> TextService {
        let service = TextService::new(Box::new(move || {
            let holder = holder.clone();
            Ok(Parts {
                models: std::env::temp_dir().join("toolcrab-rewrite-no-models"),
                fetch: Arc::new(FakeFetch(Mutex::default())),
                memory: None,
                holder: Box::new(move || Ok(holder.clone() as Arc<dyn TextHolder>)),
            })
        }));
        service.start().unwrap();
        service
    }

    fn rewritten(end: Result<String, LlmError>) -> (Result<String, RewriteError>, String) {
        let holder = Arc::new(ScriptedHolder::default());
        *holder.end.lock().unwrap() = Some(end);
        let rewriter = ModelRewriter::new(service(holder.clone()));
        let mut pieces = String::new();
        let result = rewriter.rewrite(
            "sys",
            "user",
            &Options::default(),
            &mut |piece| pieces.push_str(piece),
            &AtomicBool::new(true),
        );
        assert_eq!(
            holder.asked.lock().unwrap().as_slice(),
            [("sys".to_string(), "user".to_string(), true)],
            "the call and its cancel flag go through as they are"
        );
        (result, pieces)
    }

    #[test]
    fn the_model_rewriter_passes_the_answer_and_its_pieces_through() {
        let (result, pieces) = rewritten(Ok("Done.".into()));
        assert_eq!(result, Ok("Done.".into()));
        assert_eq!(pieces, "Piece");
    }

    #[test]
    fn every_engine_error_becomes_its_rewrite_error() {
        let path = PathBuf::from("/m/model.gguf");
        let failed = |error: LlmError| RewriteError::Failed(error.to_string());
        let refused = toolcrab_engine_kit::NoRoom {
            needs: 3_000_000_001,
            busy: 5_000_000_000,
        };
        let cases = [
            (LlmError::ModelMissing(path.clone()), RewriteError::NoModel),
            (
                LlmError::ModelUnreadable {
                    path,
                    reason: "bad magic".into(),
                },
                RewriteError::NoModel,
            ),
            (
                LlmError::TooLong {
                    tokens: 9_000,
                    limit: 8_192,
                },
                RewriteError::TooLong,
            ),
            (LlmError::Cancelled, RewriteError::Cancelled),
            (LlmError::NoRoom(refused), RewriteError::NoRoom(refused)),
            (
                LlmError::Unfinished {
                    partial: "half".into(),
                },
                RewriteError::Cut("half".into()),
            ),
            (
                LlmError::Unfinished { partial: "".into() },
                failed(LlmError::Unfinished { partial: "".into() }),
            ),
            (
                LlmError::Unfinished {
                    partial: " \n".into(),
                },
                failed(LlmError::Unfinished {
                    partial: " \n".into(),
                }),
            ),
            (LlmError::OutOfMemory, RewriteError::OutOfMemory),
            (
                LlmError::Engine("decode -1".into()),
                failed(LlmError::Engine("decode -1".into())),
            ),
        ];
        for (error, want) in cases {
            let shown = error.to_string();
            assert_eq!(rewritten(Err(error)).0, Err(want.clone()), "{shown}");
            if let RewriteError::Failed(why) = want {
                assert!(!why.is_empty() && why == shown, "the engine's words: {why}");
            }
        }
        assert!(
            rewrite_error(LlmError::Engine("decode -1".into()))
                .to_string()
                .contains("decode -1")
        );
        assert_eq!(
            RewriteError::NoRoom(refused).to_string(),
            "the text model did not load: not enough memory: needs 3001 MB, 5000 MB in use by \
             busy models",
            "the reason keeps both sizes"
        );
    }

    #[test]
    fn the_model_rewriter_is_ready_exactly_while_it_was_told_the_model_is_there() {
        let rewriter = ModelRewriter::new(service(Arc::default()));
        assert_eq!(rewriter.ready(), RewriterState::Absent, "until told");
        rewriter.model_present(true);
        assert_eq!(rewriter.ready(), RewriterState::Ready);
        rewriter.model_present(true);
        assert_eq!(rewriter.ready(), RewriterState::Ready, "told twice");
        rewriter.model_present(false);
        assert_eq!(rewriter.ready(), RewriterState::Absent);
        let none = NoRewriter;
        none.model_present(true);
        assert_eq!(
            none.ready(),
            RewriterState::Absent,
            "no engine, never ready"
        );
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
            fill("In {LANG}. Write {LANG}.", &d, None),
            format!("In {UNKNOWN_LANGUAGE}. Write {UNKNOWN_LANGUAGE}.")
        );
        d.chunks = vec![spoken(0, 10, "en"), spoken(10, 100, "uk")];
        d.text = "Привіт, як справи?".into();
        assert_eq!(
            fill("  In {LANG}. Write {LANG}.\n", &d, None),
            "In Ukrainian. Write Ukrainian."
        );
        assert_eq!(fill("Make it short.", &d, None), "Make it short.");
        assert_eq!(fill("{lang} {LANG", &d, None), "{lang} {LANG", "exact only");
        assert_eq!(message("Hi."), "<text>\nHi.\n</text>");
    }

    #[test]
    fn the_target_placeholder_takes_the_english_name_of_the_target_and_stays_without_one() {
        let mut d = in_state(State::Done);
        d.chunks = vec![spoken(0, 100, "ru")];
        d.text = "Привет, как дела?".into();
        let instruction = "From {LANG} into {TARGET}.";
        assert_eq!(
            fill(instruction, &d, Some("de")),
            "From Russian into German."
        );
        assert_eq!(fill(instruction, &d, None), "From Russian into {TARGET}.");
        d.text_lang = Some("de".into());
        d.text = "Hallo, wie geht es dir?".into();
        assert_eq!(
            fill(instruction, &d, Some("uk")),
            "From German into Ukrainian.",
            "the language of the text, not of the chunks"
        );
    }

    #[test]
    fn the_source_language_is_the_text_langs_else_the_chunks_and_only_for_a_matching_script() {
        let mut d = in_state(State::Done);
        assert_eq!(source_language(&d), None, "no chunks");
        d.chunks = vec![spoken(0, 10, "en"), spoken(10, 100, "ru")];
        d.text = "Привет, как дела?".into();
        assert_eq!(source_language(&d), Some("ru"));
        d.text_lang = Some("de".into());
        assert_eq!(
            source_language(&d),
            None,
            "the text is not in German script"
        );
        d.text = "Hallo, wie geht es dir?".into();
        assert_eq!(source_language(&d), Some("de"), "text_lang wins");
        d.text_lang = Some("xx".into());
        assert_eq!(source_language(&d), None, "not an offered language");
        d.text_lang = None;
        d.text = "Hello there, how are you?".into();
        assert_eq!(source_language(&d), None, "the chunks say Russian");
    }

    /// `fill` of `{LANG}` on a dictation whose speech is tagged `lang` and whose text is `text`.
    fn d_with(text: &str, lang: &str, want: &str) {
        let mut d = in_state(State::Done);
        d.chunks = vec![spoken(0, 100, lang)];
        d.text = text.into();
        assert_eq!(fill("{LANG}", &d, None), want, "{lang}: {text}");
    }

    #[test]
    fn the_name_stays_while_most_letters_are_in_the_script_of_the_language() {
        let cases = [
            ("Um, so, the shelf should be one meter long.", "ru", None),
            (
                "Нужно обновить README и запушить в GitHub.",
                "ru",
                Some("Russian"),
            ),
            ("abcd абвг", "ru", None),
            ("abcd абвгд", "ru", Some("Russian")),
            ("abcde абвг", "ru", None),
            ("123, 4.5 — 6%!", "ru", None),
            ("", "ru", None),
            ("   ", "en", None),
            ("Das Regal ist einen Meter lang.", "de", Some("German")),
            ("The shelf is one meter long.", "de", Some("German")),
            ("棚の長さは一メートルです。", "ja", Some("Japanese")),
            ("カタカナだけ", "ja", Some("Japanese")),
            ("这个架子一米长。", "zh", Some("Chinese")),
            ("棚の長さはいちメートルです。", "zh", None),
            ("선반 길이는 1미터 漢字입니다.", "ko", Some("Korean")),
            (
                "Полиця має бути один метр завдовжки.",
                "ru",
                Some("Russian"),
            ),
            ("Полка один метр.", "en", None),
            ("Полица је дугачка један метар.", "sr", Some("Serbian")),
            ("Polica je dugačka jedan metar.", "sr", Some("Serbian")),
            ("Το ράφι είναι ένα μέτρο.", "el", Some("Greek")),
            ("الرف طوله متر واحد", "ar", Some("Arabic")),
            ("شیلف ایک میٹر لمبا ہے", "ur", Some("Urdu")),
            ("המדף באורך מטר אחד", "he", Some("Hebrew")),
            ("शेल्फ एक मीटर लंबा है", "hi", Some("Hindi")),
            ("அலமாரி ஒரு மீட்டர் நீளம்", "ta", Some("Tamil")),
            ("ชั้นวางยาวหนึ่งเมตร", "th", Some("Thai")),
            ("The shelf.", "xx", None),
        ];
        for (text, lang, want) in cases {
            d_with(text, lang, want.unwrap_or(UNKNOWN_LANGUAGE));
        }
        assert_eq!(language_name(None, "Hello."), UNKNOWN_LANGUAGE, "no tag");
    }

    #[test]
    fn every_offered_language_keeps_its_name_on_a_text_in_its_own_script() {
        let samples = [
            (Script::Latin, "Hello"),
            (Script::Cyrillic, "Привет"),
            (Script::Greek, "Γεια"),
            (Script::Arabic, "مرحبا"),
            (Script::Hebrew, "שלום"),
            (Script::Devanagari, "नमस्ते"),
            (Script::Tamil, "வணக்கம்"),
            (Script::Thai, "สวัสดี"),
            (Script::Han, "你好"),
            (Script::Hiragana, "こんにちは"),
            (Script::Katakana, "コンニチハ"),
            (Script::Hangul, "안녕하세요"),
        ];
        for language in LANGUAGES {
            let (_, name, scripts) = ENGLISH_NAMES
                .iter()
                .find(|(code, ..)| *code == language.code)
                .unwrap();
            assert!(!scripts.is_empty(), "{}", language.code);
            for (script, text) in samples {
                let want = if scripts.contains(&script) {
                    name
                } else {
                    UNKNOWN_LANGUAGE
                };
                assert_eq!(
                    language_name(Some(language.code), text),
                    want,
                    "{} on {text}",
                    language.code
                );
            }
        }
    }
}
