use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc::{Receiver, Sender, channel};

use toolcrab_core::duck::Ducking;
use toolcrab_core::fault::Fault;
use toolcrab_engine_kit::{Budget, Holder, Keep};
use toolcrab_fetch::DownloadError;
use toolcrab_speech::arbiter::{Arbiter, Voice};
use toolcrab_tts::fake::{Clock as FakeClock, FakeEngine, RealClock};
use toolcrab_tts::{LoadOptions, Loads, ModelFiles};

use super::*;
use crate::testing::{FakeFetch, FakeSounds, FakeSources, Step, deps, folder, install, until};
use crate::{Deps, Model, Publish, Status, finish_stops, start};

/// The fake engine's waits: each load, and each piece of a unit's sound.
const LOAD: Duration = Duration::from_millis(1);
const CHUNK: Duration = Duration::from_millis(2);
/// The limit the rig reads with.
const MAX: usize = 60;

/// Lets `left` waits through, every one while it is `None`.
#[derive(Default)]
struct Gate {
    left: Mutex<Option<usize>>,
    waiting: AtomicUsize,
    moved: Condvar,
}

impl Gate {
    fn set(&self, left: Option<usize>) {
        *lock(&self.left) = left;
        self.moved.notify_all();
    }

    fn pass(&self) {
        let mut left = lock(&self.left);
        self.waiting.fetch_add(1, Ordering::SeqCst);
        while *left == Some(0) {
            left = self.moved.wait(left).unwrap_or_else(|e| e.into_inner());
        }
        if let Some(n) = left.as_mut() {
            *n -= 1;
        }
        self.waiting.fetch_sub(1, Ordering::SeqCst);
    }

    fn waits(&self) -> bool {
        self.waiting.load(Ordering::SeqCst) > 0
    }
}

/// The engine's clock: a load and a piece of sound each pass their own gate; a piece panics
/// while `panic` is set.
#[derive(Default)]
struct Gates {
    load: Gate,
    chunk: Gate,
    panic: AtomicBool,
}

impl FakeClock for Gates {
    fn sleep(&self, duration: Duration) {
        match duration {
            LOAD => self.load.pass(),
            CHUNK => {
                self.chunk.pass();
                assert!(!self.panic.load(Ordering::SeqCst), "the engine broke");
            }
            _ => {}
        }
    }
}

struct Rig {
    dir: PathBuf,
    fetch: Arc<FakeFetch>,
    published: Arc<Mutex<Vec<Status>>>,
    budget: Arc<Budget>,
    arbiter: Arbiter,
    sounds: Arc<FakeSounds>,
    sources: Arc<FakeSources>,
    gates: Arc<Gates>,
    ducking: Ducking,
    model: Arc<VoiceModel<FakeEngine>>,
}

impl Rig {
    /// A ready model over the gated engine, reading at most `MAX` characters.
    fn new(name: &str) -> Self {
        let rig = Self::with(name, true, |_| {});
        until("the start", || rig.model.status().state == State::Ready);
        rig
    }

    /// `new` with room for `SIX`.
    fn roomy(name: &str) -> Self {
        let rig = Self::with(name, true, |deps| deps.max_chars = SIX.len());
        until("the start", || rig.model.status().state == State::Ready);
        rig
    }

    /// `new` without the wait for the start, and `change` made to the parts.
    fn with(name: &str, files: bool, change: impl FnOnce(&mut Deps<FakeEngine>)) -> Self {
        let dir = folder(name);
        if files {
            install(&dir);
        }
        let fetch = Arc::new(FakeFetch::default());
        let published = Arc::new(Mutex::new(Vec::new()));
        let seen = published.clone();
        let publish: Publish = Arc::new(move |status| lock(&seen).push(status));
        let budget = Arc::new(Budget::new(1_000));
        let (arbiter, sounds, sources) = (Arbiter::default(), Arc::default(), Arc::default());
        let gates = Arc::new(Gates::default());
        let ducking = Ducking::default();
        let clock = gates.clone();
        let deps = Deps {
            engine: Box::new(move || {
                Ok(FakeEngine::new(clock)
                    .with_load_delay(LOAD)
                    .with_chunk_delay(CHUNK))
            }),
            max_chars: MAX,
            arbiter: Arbiter::clone(&arbiter),
            ducking: ducking.clone(),
            sounds: Arc::clone(&sounds) as Arc<dyn Sounds>,
            sources: Arc::clone(&sources) as Arc<dyn Sources>,
            ..deps(&dir, true, fetch.clone(), Some(budget.clone()))
        };
        let mut deps = deps;
        change(&mut deps);
        let model = start(deps, Keep::FiveMinutes, publish).unwrap();
        Self {
            dir,
            fetch,
            published,
            budget,
            arbiter,
            sounds,
            sources,
            gates,
            ducking,
            model,
        }
    }

    fn read_in(&self, source: Source, language: Language) -> Result<u64, ReadError> {
        self.read_with(source, language, &[])
    }

    /// Reads `source` with the voices of `chosen` (ids).
    fn read_with(
        &self,
        source: Source,
        language: Language,
        chosen: &[&str],
    ) -> Result<u64, ReadError> {
        let mut voices: Chosen = Default::default();
        for (slot, id) in voices.iter_mut().zip(chosen) {
            *slot = Some(toolcrab_tts::voices::voice(id).unwrap());
        }
        Model::read(
            &*self.model,
            Reading {
                source,
                speed: 1.0,
                language,
                portuguese: Portuguese::Brazil,
                voices,
            },
        )
    }

    /// The voice file of each unit spoken, as `<id>.rvq`.
    fn voices_used(&self) -> Vec<String> {
        self.engine()
            .loader()
            .0
            .units()
            .into_iter()
            .map(|unit| {
                let name = unit.voice.path.file_name().unwrap();
                name.to_string_lossy().into_owned()
            })
            .collect()
    }

    fn read(&self, source: Source) -> Result<u64, ReadError> {
        self.read_in(source, Language::En)
    }

    /// Puts `text` on the clipboard and reads it.
    fn read_text(&self, text: &str) -> u64 {
        self.sources.copy(text);
        self.read(Source::Clipboard).unwrap()
    }

    /// Reads `text` and its `blocks` handed over in the app; the clipboard named as its source is
    /// not read.
    fn read_given(&self, text: &str, blocks: Vec<TextBlock>) -> u64 {
        let reading = Reading {
            source: Source::Clipboard,
            speed: 1.0,
            language: Language::En,
            portuguese: Portuguese::Brazil,
            voices: Chosen::default(),
        };
        Model::read_given(&*self.model, text.into(), blocks, reading).unwrap()
    }

    fn outcome(&self, id: u64) -> Outcome {
        Model::outcome(&*self.model, id).unwrap()
    }

    /// Waits for reading `id` to end and gives how.
    fn ended(&self, id: u64) -> Outcome {
        until("the reading's end", || {
            !matches!(
                self.outcome(id),
                Outcome::Preparing | Outcome::Speaking { .. }
            ) && !self.reading()
        });
        self.outcome(id)
    }

    fn reading(&self) -> bool {
        self.model.status().reading
    }

    fn cues(&self) -> Vec<Cue> {
        self.sounds.cues()
    }

    fn engine(&self) -> Arc<SpeechHolder<FakeEngine>> {
        self.model.holder().unwrap()
    }

    fn loaded(&self) -> bool {
        self.engine().state().loaded.is_some()
    }

    /// The texts the engine was asked to speak.
    fn spoken(&self) -> Vec<String> {
        self.engine()
            .loader()
            .0
            .units()
            .into_iter()
            .map(|unit| unit.text)
            .collect()
    }

    /// Reads a text of two units and waits while the second is being spoken and the first plays.
    fn speaking(&self) -> u64 {
        self.speaking_in("First one here. Second one here.")
    }

    /// `speaking` of `text`, of two units or more.
    fn speaking_in(&self, text: &str) -> u64 {
        self.gates.chunk.set(Some(toolcrab_tts::fake::CHUNKS));
        let id = self.read_text(text);
        until("the second unit", || {
            self.gates.chunk.waits() && self.spoken().len() == 2
        });
        assert_eq!(self.outcome(id), Outcome::Speaking { cut: false });
        assert_eq!(self.arbiter.sounding(), Some(Voice::ReadAloud));
        assert!(self.reading());
        id
    }

    /// The speech's sound is gone: no floor and no output running.
    fn silent(&self) {
        until("the silence", || {
            self.arbiter.sounding().is_none() && self.sounds.running.load(Ordering::SeqCst) == 0
        });
    }

    fn open(&self) {
        self.gates.load.set(None);
        self.gates.chunk.set(None);
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.open();
        self.model.stop();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn the_limit_keeps_text_up_to_it_whole_and_cuts_longer_text_at_a_sentence_end() {
    assert_eq!(within_limit("", 10), ("", false));
    assert_eq!(
        within_limit("a", 1),
        ("a", false),
        "one char at a limit of one"
    );
    assert_eq!(
        within_limit("ab", 1),
        ("a", true),
        "no end, no space: at the limit"
    );
    let at_limit = "Word word. Word.";
    assert_eq!(
        within_limit(at_limit, 16),
        (at_limit, false),
        "exactly the limit"
    );
    assert_eq!(
        within_limit("Word word. Words.", 16),
        ("Word word.", true),
        "one over: after the last whole sentence"
    );
    assert_eq!(
        within_limit("It costs 3.50 euros today", 12),
        ("It costs", true),
        "a point inside a number ends no sentence: at the last space"
    );
    assert_eq!(
        within_limit("Line one\nline two goes on", 15),
        ("Line one\n", true),
        "a line break ends a part"
    );
    for break_ in ["\r", "\u{2028}", "\u{2029}"] {
        let text = format!("Line one{break_}line two goes on");
        assert_eq!(
            within_limit(&text, 15),
            (&text[..8 + break_.len()], true),
            "{break_:?} ends a part"
        );
    }
    assert_eq!(
        within_limit("Привіт. Як справи у тебе", 12),
        ("Привіт.", true),
        "counted in characters, cut on a character boundary"
    );
    assert_eq!(within_limit("これは。日本語です", 6), ("これは。", true));
    let long = "Word word. ".repeat(MAX_READ_CHARS);
    let (kept, cut) = within_limit(&long, MAX_READ_CHARS);
    assert!(cut && kept.chars().count() <= MAX_READ_CHARS && kept.ends_with('.'));
}

#[test]
fn a_text_is_read_with_a_cue_first_in_the_settings_voice_and_frees_the_floor() {
    let rig = Rig::new("read-plain");
    let id = rig.read_text("Hello there, friend. This is a test.\n\nA second paragraph.");
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(
        rig.cues(),
        [Cue::Accepted],
        "the end of a whole text is silent"
    );
    assert_eq!(
        rig.spoken(),
        [
            "Hello there, friend.",
            "This is a test.",
            "A second paragraph."
        ]
    );
    let unit = rig.engine().loader().0.units()[0].clone();
    assert_eq!(unit.steps, 1, "the tier's steps");
    assert!(unit.duration.is_some(), "English is budgeted");
    assert!(unit.voice.path.ends_with("voices/en-f1.rvq"), "{unit:?}");
    assert!(rig.sounds.heard.load(Ordering::SeqCst) > 0, "it was played");
    rig.silent();
    assert!(!rig.reading());
}

#[test]
fn a_heading_is_spoken_apart_from_the_text_under_it() {
    let rig = Rig::new("read-heading");
    let id = rig.read_text("Testing principles\r\nLearn why. Study contracts.");
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(
        rig.spoken(),
        ["Testing principles", "Learn why. Study contracts."]
    );
    rig.silent();
}

#[test]
fn text_of_a_language_without_voices_is_read_in_the_default_languages_voice() {
    let rig = Rig::new("read-fallback");
    rig.sources.copy("これは日本語です。");
    let id = rig.read_in(Source::Clipboard, Language::De).unwrap();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    let unit = rig.engine().loader().0.units()[0].clone();
    assert!(unit.voice.path.ends_with("voices/de-f1.rvq"), "{unit:?}");
}

#[test]
fn each_language_is_read_in_its_chosen_voice_else_its_recommended_one() {
    let rig = Rig::new("read-chosen");
    rig.sources.copy("Hello there, how are you today?");
    let id = rig
        .read_with(Source::Clipboard, Language::En, &["en-m2"])
        .unwrap();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(
        rig.voices_used(),
        ["en-m2.rvq"],
        "the choice of the text's language"
    );

    rig.sources
        .copy("Hello there, how are you?\n\nЭто был хороший день.");
    let id = rig
        .read_with(Source::Clipboard, Language::En, &["ru-fhigh", "en-m4"])
        .unwrap();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(
        rig.voices_used()[1..],
        ["en-m4.rvq", "ru-fhigh.rvq"],
        "each language its own, in any order of the choice"
    );

    rig.sources
        .copy("Schöne Grüße aus München über die Brücke.");
    let id = rig
        .read_with(Source::Clipboard, Language::En, &["en-m2", "ru-m1"])
        .unwrap();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(
        rig.voices_used().last().unwrap(),
        "de-f1.rvq",
        "nothing chosen for German: the recommended voice"
    );

    let japanese = "これは日本語です。";
    let options = PrepareOptions {
        default_language: Language::De,
        expand: true,
        portuguese: Portuguese::Brazil,
    };
    let pieces = toolcrab_tts::prepare(japanese, &options);
    assert!(
        !pieces.is_empty() && pieces.iter().all(|piece| piece.language == Language::Ja),
        "told as Japanese, not left to the default language"
    );
    assert_eq!(spoken(Language::Ja, Language::De), Language::De);
    rig.sources.copy(japanese);
    let id = rig
        .read_with(Source::Clipboard, Language::De, &["de-m3"])
        .unwrap();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(
        rig.voices_used().last().unwrap(),
        "de-m3.rvq",
        "a language without voices: the default language's chosen one"
    );
}

/// Decision record: `docs/adr/0103-tts-numbers-only-when-sure.md`.
#[test]
fn an_unsure_sentence_is_read_in_the_voice_of_the_text_around_it() {
    let rig = Rig::with("read-unsure", true, |deps| deps.max_chars = 1_000);
    until("the start", || rig.model.status().state == State::Ready);
    rig.gates.load.set(Some(0));
    let id = rig.read_text(
        "Die Mannschaft ist sehr gut und hat eine neue Trainerin. Angela Merkel besuchte 2019 \
         Frankreichs Hauptstadt Paris. Danach war sie wieder in Berlin.",
    );
    until("the load", || rig.gates.load.waits());
    let place = Model::place(&*rig.model).unwrap();
    let languages: Vec<&str> = place.texts.iter().map(|unit| unit.language).collect();
    rig.open();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.voices_used(), ["de-f1.rvq"; 3]);
    assert_eq!(languages, ["de"; 3]);
    assert!(rig.spoken()[1].contains("2019"), "the digits stay");
}

#[test]
fn a_sample_without_the_model_is_refused_as_a_reading_is() {
    let rig = Rig::with("sample-no-model", false, |_| {});
    let no_model = State::Unready(Reason::NoModel);
    until("the state", || rig.model.status().state == no_model);
    let refusal = rig
        .read_with(Source::Sample("Hello!"), Language::En, &[])
        .unwrap_err();
    assert_eq!(refusal, ReadError::Unready(Reason::NoModel));
    assert_eq!(rig.sounds.notices(), [refusal]);
    assert_eq!(rig.cues(), [Cue::Error]);
    assert!(!rig.reading());
}

#[test]
fn nothing_to_read_is_its_own_cue_and_error_and_loads_nothing() {
    let rig = Rig::new("read-nothing");
    for text in ["", " \n\t  ", "."] {
        lock(&rig.sounds.cues).clear();
        let id = rig.read_text(text);
        assert_eq!(
            rig.ended(id),
            Outcome::Failed(ReadError::EmptyClipboard),
            "{text:?}"
        );
        assert_eq!(
            rig.cues(),
            [Cue::NothingToRead],
            "{text:?}: no accepted cue"
        );
    }
    *lock(&rig.sources.clipboard) = Ok(Found::Nothing);
    let id = rig.read(Source::Clipboard).unwrap();
    assert_eq!(rig.ended(id), Outcome::Failed(ReadError::EmptyClipboard));
    assert!(rig.spoken().is_empty());
    assert_eq!(rig.engine().loader().0.loads(), 0, "no load for nothing");
}

#[test]
fn one_character_is_read() {
    let rig = Rig::new("read-one");
    let id = rig.read_text("A");
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.spoken(), ["A"]);
}

#[test]
fn a_text_at_the_limit_is_read_whole_and_one_over_is_cut_with_the_cue_at_its_end() {
    let rig = Rig::new("read-limit");
    let whole = format!("{}Word.", "Word word. ".repeat(5));
    assert_eq!(whole.chars().count(), MAX);
    let id = rig.read_text(&whole);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(
        rig.spoken().concat().to_lowercase().matches("word").count(),
        11
    );
    assert_eq!(rig.cues(), [Cue::Accepted]);

    lock(&rig.sounds.cues).clear();
    let over = format!("{}Words.", "Word word. ".repeat(5));
    let id = rig.read_text(&over);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: true });
    assert!(!rig.spoken().concat().contains("Words"));
    assert_eq!(rig.cues(), [Cue::Accepted, Cue::Cut]);
}

#[test]
fn the_selection_is_read_only_when_given_and_the_clipboard_is_never_touched() {
    let rig = Rig::new("read-selection");
    *lock(&rig.sources.selection) = Ok(Found::Text("Selected words.".into(), Vec::new()));
    let id = rig.read(Source::Selection).unwrap();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.spoken(), ["Selected words."]);
    for (found, error, cue) in [
        (
            Ok(Found::Nothing),
            ReadError::NothingSelected,
            Cue::NothingToRead,
        ),
        (Ok(Found::CopyOnly), ReadError::CopyFirst, Cue::Error),
        (
            Err(Failure::NeedsAccessibility),
            ReadError::Failed(Failure::NeedsAccessibility),
            Cue::Error,
        ),
    ] {
        lock(&rig.sounds.cues).clear();
        lock(&rig.sounds.notices).clear();
        *lock(&rig.sources.selection) = found;
        let id = rig.read(Source::Selection).unwrap();
        assert_eq!(rig.ended(id), Outcome::Failed(error.clone()));
        assert_eq!(rig.cues(), [cue]);
        let told = if cue == Cue::Error {
            vec![error]
        } else {
            vec![]
        };
        assert_eq!(
            rig.sounds.notices(),
            told,
            "nothing selected has its cue only"
        );
    }
    assert_eq!(rig.sources.clipboard_reads.load(Ordering::SeqCst), 0);
}

#[test]
fn a_stop_before_the_load_ends_never_speaks() {
    let rig = Rig::new("stop-loading");
    rig.gates.load.set(Some(0));
    let id = rig.read_text("Never heard.");
    until("the load", || rig.gates.load.waits());
    assert!(rig.reading());
    Model::stop_reading(&*rig.model, None);
    assert!(!rig.reading(), "at once");
    assert_eq!(rig.outcome(id), Outcome::Stopped);
    rig.gates.load.set(None);
    until("the load's end", || !rig.engine().state().busy);
    assert!(rig.spoken().is_empty());
    assert_eq!(rig.sounds.opened.load(Ordering::SeqCst), 0, "no output");
    assert_eq!(rig.outcome(id), Outcome::Stopped);
    assert_eq!(rig.cues(), [Cue::Accepted], "a stop is silent");
}

/// Six units: one paragraph each, as sentences of one paragraph go in pairs.
const SIX: &str = "One.\n\nTwo.\n\nThree.\n\nFour.\n\nFive.\n\nSix.";

#[test]
fn a_stop_during_the_speech_silences_it_at_once_and_no_unit_is_spoken_after_it() {
    let rig = Rig::roomy("stop-speaking");
    let id = rig.speaking_in(SIX);
    Model::stop_reading(&*rig.model, None);
    assert!(!rig.reading());
    assert_eq!(rig.outcome(id), Outcome::Stopped);
    rig.silent();
    let heard = rig.sounds.heard.load(Ordering::SeqCst);
    rig.open();
    until("the second unit's end", || !rig.engine().state().busy);
    assert_eq!(rig.spoken().len(), 2, "no unit after the stop, of six");
    assert_eq!(
        rig.sounds.heard.load(Ordering::SeqCst),
        heard,
        "nothing heard after it"
    );
    assert_eq!(rig.outcome(id), Outcome::Stopped);
    assert_eq!(rig.cues(), [Cue::Accepted]);
}

#[test]
fn a_given_text_is_read_with_the_limit_and_nothing_of_a_selection_and_no_source_is_read() {
    let rig = Rig::new("read-given");
    rig.sources.copy("Copied words.");
    *lock(&rig.sources.on_read) = Some(Box::new(|| panic!("a source was read")));
    let id = rig.read_given("Given words.", Vec::new());
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.spoken(), ["Given words."]);
    assert_eq!(rig.cues(), [Cue::Accepted]);

    lock(&rig.sounds.cues).clear();
    let over = format!("{}Words.", "Word word. ".repeat(5));
    let id = rig.read_given(&over, Vec::new());
    assert_eq!(rig.ended(id), Outcome::Finished { cut: true });
    assert!(!rig.spoken().concat().contains("Words"));
    assert_eq!(rig.cues(), [Cue::Accepted, Cue::Cut]);

    for text in ["", " \n\t  ", "."] {
        lock(&rig.sounds.cues).clear();
        let id = rig.read_given(text, Vec::new());
        assert_eq!(
            rig.ended(id),
            Outcome::Failed(ReadError::NothingSelected),
            "{text:?}"
        );
        assert_eq!(rig.cues(), [Cue::NothingToRead], "{text:?}");
    }
    assert!(
        rig.sounds.notices().is_empty(),
        "nothing selected has its cue only"
    );
    assert_eq!(rig.sources.clipboard_reads.load(Ordering::SeqCst), 0);
}

#[test]
fn a_given_text_with_blocks_is_spoken_as_the_same_selection_is() {
    let rig = Rig::new("read-given-blocks");
    let (text, blocks) = blocks::page(&[
        ("Tea\n", BlockKind::Heading),
        ("• |Boil\n", BlockKind::ListItem),
        ("• |Pour\n", BlockKind::ListItem),
    ]);
    *lock(&rig.sources.selection) = Ok(Found::Text(text.clone(), blocks.clone()));
    let id = rig.read(Source::Selection).unwrap();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    let selected = rig.spoken();
    assert_eq!(selected, ["Tea", "Boil", "Pour"]);
    let id = rig.read_given(&text, blocks);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.spoken()[selected.len()..], selected);
    rig.silent();
}

/// Reads `text` handed over in the app, of two units or more, and waits while the second is
/// being spoken and the first plays.
fn speaking_given(rig: &Rig, text: &str) -> u64 {
    rig.gates.chunk.set(Some(toolcrab_tts::fake::CHUNKS));
    let id = rig.read_given(text, Vec::new());
    until("the given text's second unit", || {
        rig.gates.chunk.waits() && rig.spoken().len() == 2
    });
    assert_eq!(rig.outcome(id), Outcome::Speaking { cut: false });
    id
}

#[test]
fn a_given_text_shows_in_the_player_and_a_second_one_replaces_it() {
    let rig = Rig::new("read-given-twice");
    let first = speaking_given(&rig, "First one here. Second one here.");
    let status = rig.model.status();
    assert!(status.reading && status.sample.is_none(), "{status:?}");
    let place = Model::place(&*rig.model).unwrap();
    assert_eq!(place.texts[0].text, "First one here.");
    let second = rig.read_given("The next text.", Vec::new());
    assert!(second > first);
    assert_eq!(rig.outcome(first), Outcome::Replaced);
    rig.open();
    assert_eq!(rig.ended(second), Outcome::Finished { cut: false });
    assert_eq!(rig.spoken().last().unwrap(), "The next text.");
    assert_eq!(rig.cues(), [Cue::Accepted, Cue::Accepted]);
    rig.silent();
}

#[test]
fn a_stop_silences_a_given_text_at_once() {
    let rig = Rig::roomy("stop-given");
    let id = speaking_given(&rig, SIX);
    assert_eq!(Model::stop_reading(&*rig.model, None), Some(id));
    assert!(!rig.reading());
    assert_eq!(rig.outcome(id), Outcome::Stopped);
    rig.silent();
    assert_eq!(rig.cues(), [Cue::Accepted]);
}

/// The reading that runs.
fn job_of(rig: &Rig) -> Arc<Job> {
    lock(&rig.model.inner).job.clone().unwrap()
}

/// Each unit the player told it plays, in order.
fn told(progress: &Progress) -> Vec<usize> {
    lock(&progress.played).told.clone()
}

/// Reads `SIX` with its playback held in the first unit, and waits while the engine waits for
/// it, between two units: no use of the model runs. The player told unit 0 by then; a report
/// that comes after a seek is of the old place and dropped.
fn waiting(rig: &Rig) -> u64 {
    rig.sounds.hold.store(true, Ordering::SeqCst);
    let before = rig.spoken().len();
    let id = rig.read_text(SIX);
    let told_first = || {
        lock(&rig.model.inner).job.is_some() && {
            let job = job_of(rig);
            job.id == id && told(&job.progress) == [0]
        }
    };
    until("the window, unit 0 told", || {
        rig.spoken().len() == before + 1 + AHEAD
            && !rig.engine().state().busy
            && rig.outcome(id) == Outcome::Speaking { cut: false }
            && told_first()
    });
    assert!(rig.reading());
    id
}

#[test]
fn the_engine_runs_at_most_two_units_ahead_of_the_one_playing() {
    let rig = Rig::roomy("ahead");
    let id = waiting(&rig);
    assert_eq!(rig.spoken().len(), 3, "unit 0 plays, two ahead, no more");
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.spoken().len(), 6, "all once played on");
}

#[test]
fn a_stop_after_the_end_changes_nothing() {
    let rig = Rig::new("stop-ended");
    let id = rig.read_text("Short.");
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    Model::stop_reading(&*rig.model, None);
    assert_eq!(rig.outcome(id), Outcome::Finished { cut: false });
    assert_eq!(rig.cues(), [Cue::Accepted]);
}

#[test]
fn a_second_reading_stops_the_first_and_is_read_instead() {
    let rig = Rig::new("read-twice");
    let first = rig.speaking();
    rig.sources.copy("The next text.");
    let second = rig.read(Source::Clipboard).unwrap();
    assert!(second > first);
    assert_eq!(rig.outcome(first), Outcome::Replaced);
    rig.open();
    assert_eq!(rig.ended(second), Outcome::Finished { cut: false });
    assert_eq!(rig.spoken().last().unwrap(), "The next text.");
    assert_eq!(rig.cues(), [Cue::Accepted, Cue::Accepted]);
    assert_eq!(rig.outcome(first), Outcome::Replaced);
    assert!(Model::outcome(&*rig.model, second + 1).is_none());
    rig.silent();
}

#[test]
fn a_reading_is_refused_while_a_dictation_records_with_no_cue() {
    let rig = Rig::new("read-recording");
    let recording = rig.arbiter.record();
    rig.sources.copy("Not now.");
    assert_eq!(rig.read(Source::Clipboard), Err(ReadError::Recording));
    assert!(
        rig.cues().is_empty(),
        "a cue would not sound during the recording"
    );
    assert!(rig.sounds.notices().is_empty(), "the dictation is in front");
    assert!(!rig.reading());
    drop(recording);
    let id = rig.read(Source::Clipboard).unwrap();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
}

#[test]
fn a_recording_that_starts_mid_reading_silences_it_for_good() {
    let rig = Rig::new("record-mid");
    let id = rig.speaking();
    let recording = rig.arbiter.record();
    rig.silent();
    rig.open();
    assert_eq!(rig.ended(id), Outcome::Stopped);
    assert_eq!(
        rig.cues(),
        [Cue::Accepted],
        "no error cue into the microphone"
    );
    drop(recording);
}

/// Reads a text of two units and waits while the model loads; its number.
fn loading(rig: &Rig) -> u64 {
    rig.gates.load.set(Some(0));
    let id = rig.read_text("First one here. Second one here.");
    until("the load", || rig.gates.load.waits());
    assert_eq!(rig.outcome(id), Outcome::Preparing);
    id
}

#[test]
fn a_recording_that_starts_and_ends_during_the_load_drops_the_reading() {
    let rig = Rig::new("record-loading");
    let id = loading(&rig);
    drop(rig.arbiter.record());
    rig.open();
    assert_eq!(rig.ended(id), Outcome::Stopped);
    assert_eq!(rig.sounds.heard.load(Ordering::SeqCst), 0, "never sounded");
    assert_eq!(rig.arbiter.sounding(), None);
    assert_eq!(rig.cues(), [Cue::Accepted], "dropped silently");
    rig.sources.copy("Read now.");
    let next = rig.read(Source::Clipboard).unwrap();
    assert_eq!(
        rig.ended(next),
        Outcome::Finished { cut: false },
        "the next one reads"
    );
}

#[test]
fn a_replay_that_starts_during_the_load_keeps_the_floor_and_drops_the_reading() {
    let rig = Rig::new("replay-loading");
    let id = loading(&rig);
    let replay = rig
        .arbiter
        .take(Voice::Replay, || Ok::<_, ()>("the replay"))
        .unwrap();
    rig.open();
    assert_eq!(rig.ended(id), Outcome::Stopped);
    assert!(replay.is_on(), "not silenced by the older reading");
    assert_eq!(rig.arbiter.sounding(), Some(Voice::Replay));
    assert_eq!(rig.sounds.heard.load(Ordering::SeqCst), 0);
    assert_eq!(rig.cues(), [Cue::Accepted]);
    drop(replay);
    rig.sources.copy("Read now.");
    let next = rig.read(Source::Clipboard).unwrap();
    assert_eq!(rig.ended(next), Outcome::Finished { cut: false });
}

#[test]
fn a_replay_asked_before_the_reading_is_no_rival() {
    let rig = Rig::new("replay-before");
    let replay = rig
        .arbiter
        .take(Voice::Replay, || Ok::<_, ()>("the replay"))
        .unwrap();
    let id = rig.read_text("Read over it.");
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert!(!replay.is_on(), "the newer reading stopped it");
}

#[test]
fn a_reading_keeps_an_at_once_model_loaded_to_its_end_and_unloads_it_once() {
    let rig = Rig::roomy("keep-at-once");
    Model::set_keep(&*rig.model, Keep::AtOnce);
    let id = waiting(&rig);
    assert!(rig.loaded(), "kept between the units");
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.spoken().len(), 6);
    assert_eq!(rig.engine().loader().0.loads(), 1, "one load for six units");
    until("the unload", || !rig.loaded());

    let id = waiting(&rig);
    Model::stop_reading(&*rig.model, None);
    assert_eq!(rig.outcome(id), Outcome::Stopped);
    until("the unload after the stop", || {
        !rig.loaded() && !rig.reading()
    });
    assert_eq!(rig.engine().loader().0.loads(), 2);
    assert_eq!(rig.spoken().len(), 9, "nothing after the stop");
}

/// Another holder in the rig's budget, of a model that takes nearly all of it, kept `keep`; and
/// its folder.
fn other_holder(rig: &Rig, name: &str, keep: Keep) -> (Arc<SpeechHolder<FakeEngine>>, PathBuf) {
    let dir = folder(name);
    let model = dir.join("big.gguf");
    std::fs::write(&model, vec![0; 999]).unwrap();
    let other = Holder::start_sharing(
        Loads(FakeEngine::new(Arc::new(RealClock))),
        Arc::new(crate::testing::Still),
        "test-other",
        &rig.budget,
        Error::NoRoom,
    )
    .unwrap();
    other.configure(
        ModelFiles {
            model: model.clone(),
            codec: model,
            options: LoadOptions::default(),
        },
        keep,
    );
    (other, dir)
}

#[test]
fn a_reading_counts_as_in_use_for_the_budget_while_units_are_left_to_speak() {
    let rig = Rig::roomy("keep-in-use");
    let (other, other_dir) = other_holder(&rig, "keep-in-use-other", Keep::FiveMinutes);
    let id = waiting(&rig);
    let refused = other.run(&AtomicBool::new(false), |_| Ok(()));
    assert!(matches!(refused, Err(Error::NoRoom(_))), "{refused:?}");
    assert!(rig.loaded(), "not pulled away mid-reading");
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(other.run(&AtomicBool::new(false), |_| Ok(())), Ok(()));
    assert!(
        !rig.loaded(),
        "idle once the reading ended: unloaded for the other"
    );
    drop(other);
    let _ = std::fs::remove_dir_all(&other_dir);
}

#[test]
fn a_module_stop_mid_reading_ends_the_helper_for_good_and_frees_the_budget() {
    let rig = Rig::roomy("stop-module");
    let holder = rig.engine();
    let id = rig.speaking_in(SIX);
    assert!(rig.budget.in_use() > 0);
    rig.model.stop();
    assert!(!rig.reading(), "at once");
    assert_eq!(rig.outcome(id), Outcome::Stopped);
    rig.open();
    assert!(
        finish_stops(Duration::from_secs(5)),
        "the holder was dropped"
    );
    rig.silent();
    assert_eq!(holder.state().loaded, None, "the helper ended");
    assert_eq!(rig.budget.in_use(), 0);
    assert_eq!(holder.loader().0.loads(), 1, "no load after the stop");
    assert_eq!(holder.loader().0.units().len(), 2, "no unit after it");
    until("the reading's thread", || Arc::strong_count(&holder) == 1);
}

#[test]
fn a_panic_on_the_reading_thread_ends_it_as_failed_and_the_next_one_reads() {
    let rig = Rig::new("read-panics");
    let id = rig.speaking();
    assert_eq!(
        rig.sounds.running.load(Ordering::SeqCst),
        1,
        "the first unit plays"
    );
    rig.gates.panic.store(true, Ordering::SeqCst);
    rig.open();
    assert_eq!(rig.ended(id), Outcome::Failed(Failure::internal(BROKE)));
    assert_eq!(rig.cues(), [Cue::Accepted, Cue::Error]);
    rig.silent();
    assert!(!rig.loaded(), "the engine in an unknown state is dropped");
    rig.gates.panic.store(false, Ordering::SeqCst);
    lock(&rig.sounds.cues).clear();
    let id = rig.read_text("Works again.");
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.cues(), [Cue::Accepted]);
}

#[test]
fn a_deletion_stops_the_reading_first() {
    let rig = Rig::new("delete-mid");
    let id = rig.speaking();
    Model::delete(&*rig.model).unwrap();
    assert!(!rig.reading());
    assert_eq!(rig.outcome(id), Outcome::Stopped);
    rig.silent();
    rig.open();
    until("the deletion", || {
        rig.model.status().state == State::Unready(Reason::NoModel)
    });
    rig.sources.copy("Gone.");
    assert_eq!(
        rig.read(Source::Clipboard),
        Err(ReadError::Unready(Reason::NoModel))
    );
}

#[test]
fn an_engine_or_output_failure_ends_the_reading_with_the_error_cue() {
    let rig = Rig::new("read-fails");
    rig.read_text("Warm up.");
    until("the warm-up", || !rig.reading());
    lock(&rig.sounds.cues).clear();
    rig.engine()
        .loader()
        .0
        .fail_next_speak(Error::HelperDied("crash".into()));
    let id = rig.read_text("Fails.");
    assert_eq!(
        rig.ended(id),
        Outcome::Failed(ReadError::Failed(Failure::EngineStopped(Fault::other(
            "the speech engine stopped: crash"
        ))))
    );
    assert_eq!(rig.cues(), [Cue::Accepted, Cue::Error]);

    lock(&rig.sounds.cues).clear();
    rig.engine().loader().0.fail_next_speak(Error::BadRequest(
        "text of 451 characters, at most 400".into(),
    ));
    let id = rig.read_text("Refused.");
    assert_eq!(
        rig.ended(id),
        Outcome::Failed(ReadError::Failed(Failure::Refused)),
        "no size of the text in the error"
    );
    assert_eq!(rig.cues(), [Cue::Accepted, Cue::Error]);

    lock(&rig.sounds.cues).clear();
    rig.sounds.no_device.store(true, Ordering::SeqCst);
    let id = rig.read_text("No speaker.");
    assert_eq!(
        rig.ended(id),
        Outcome::Failed(ReadError::Failed(Failure::NoOutput))
    );
    assert_eq!(rig.cues(), [Cue::Accepted, Cue::Error]);
    assert_eq!(
        rig.sounds.notices(),
        [
            ReadError::Failed(Failure::EngineStopped(Fault::other(
                "the speech engine stopped: crash"
            ))),
            ReadError::Failed(Failure::Refused),
            ReadError::Failed(Failure::NoOutput),
        ],
        "one notice per failed reading"
    );
}

#[test]
fn each_error_of_the_engine_has_its_own_reason_and_a_cancel_has_none() {
    use std::io::ErrorKind;
    let other = |reason: &str| Fault::other(reason);
    let refused = |kind| Error::Io {
        kind,
        reason: "cannot start it".into(),
    };
    let not_started = |cause| {
        ReadError::Failed(Failure::EngineNotStarted(Fault {
            cause,
            reason: "speech engine I/O: cannot start it".into(),
        }))
    };
    let room = NoRoom { needs: 2, busy: 1 };
    let stopped = "the speech engine stopped: crash";
    for (error, want) in [
        (Error::Cancelled, None),
        (Error::NoRoom(room), Some(ReadError::NoRoom(room))),
        (
            Error::HelperMissing("/app/tts".into()),
            Some(ReadError::Unready(Reason::HelperMissing("/app/tts".into()))),
        ),
        (
            Error::BadRequest("text of 451 characters".into()),
            Some(ReadError::Failed(Failure::Refused)),
        ),
        (
            Error::LoadFailed("bad file".into()),
            Some(ReadError::Failed(Failure::ModelNotLoaded(other(
                "cannot load the speech model: bad file",
            )))),
        ),
        (
            Error::HelperDied("crash".into()),
            Some(ReadError::Failed(Failure::EngineStopped(other(stopped)))),
        ),
        (
            Error::GivenUpDied("crash".into()),
            Some(ReadError::Failed(Failure::EngineStopped(other(stopped)))),
        ),
        (
            Error::NotLoaded,
            Some(ReadError::Failed(Failure::EngineStopped(other(
                "the speech engine is not loaded",
            )))),
        ),
        (
            refused(ErrorKind::PermissionDenied),
            Some(not_started(Cause::NoPermission)),
        ),
        (
            refused(ErrorKind::WouldBlock),
            Some(not_started(Cause::Other)),
        ),
    ] {
        assert_eq!(engine_error(error), want);
    }
}

#[test]
fn a_voice_file_that_cannot_be_written_ends_the_reading_with_its_own_reason() {
    let rig = Rig::new("voice-unwritten");
    std::fs::write(rig.dir.join(VOICES_DIR), "a file, not a folder").unwrap();
    let id = rig.read_text("No voice.");
    let Outcome::Failed(ReadError::Failed(Failure::VoiceFile(why))) = rig.ended(id) else {
        panic!("{:?}", rig.outcome(id));
    };
    assert!(
        why.reason.starts_with("cannot write the voice file: "),
        "{why:?}"
    );
}

#[test]
fn an_output_that_fails_to_start_ends_the_reading_as_failed_and_tells() {
    let rig = Rig::new("start-fails");
    rig.sounds.fail_start.store(true, Ordering::SeqCst);
    let id = rig.read_text("No sound.");
    let failed = Failure::output("the device is gone");
    assert_eq!(rig.ended(id), Outcome::Failed(failed.clone()));
    assert_eq!(rig.cues(), [Cue::Accepted, Cue::Error]);
    assert_eq!(rig.sounds.notices(), [failed]);
    assert_eq!(rig.sounds.heard.load(Ordering::SeqCst), 0, "nothing heard");
}

#[test]
fn a_failure_of_a_long_reading_is_told_once_and_a_stop_a_replacement_or_nothing_never() {
    let rig = Rig::roomy("told-once");
    assert_eq!(Model::stop_reading(&*rig.model, None), None, "none runs");
    let first = rig.speaking_in(SIX);
    assert_eq!(Model::stop_reading(&*rig.model, None), Some(first));
    assert_eq!(
        Model::stop_reading(&*rig.model, None),
        None,
        "stopped already"
    );
    rig.silent();
    rig.open();
    let replaced = rig.read_text("Replaced.");
    let next = rig.read_text("The next text.");
    assert_eq!(rig.outcome(replaced), Outcome::Replaced);
    assert_eq!(rig.ended(next), Outcome::Finished { cut: false });
    let nothing = rig.read_text("");
    assert_eq!(
        rig.ended(nothing),
        Outcome::Failed(ReadError::EmptyClipboard)
    );
    assert!(
        rig.sounds.notices().is_empty(),
        "{:?}",
        rig.sounds.notices()
    );

    rig.engine()
        .loader()
        .0
        .fail_next_speak(Error::HelperDied("crash".into()));
    let failed = rig.read_text(SIX);
    assert!(matches!(rig.ended(failed), Outcome::Failed(_)));
    assert_eq!(
        rig.sounds.notices().len(),
        1,
        "one per reading, not per unit"
    );

    Model::refuse(&*rig.model, ReadError::FocusStayed);
    assert_eq!(
        rig.sounds.notices()[1..],
        [ReadError::FocusStayed],
        "a refusal outside `read` is told the same way"
    );
    assert_eq!(rig.cues().last(), Some(&Cue::Error));
    assert!(!rig.reading());
}

#[test]
fn no_room_in_the_budget_is_its_own_reason_until_the_next_reading() {
    let rig = Rig::new("no-room");
    let (other, other_dir) = other_holder(&rig, "no-room-other", Keep::FiveMinutes);
    let (free, wait) = channel::<()>();
    let busy = other.clone();
    let user = std::thread::spawn(move || {
        busy.run(&AtomicBool::new(false), |_| {
            let _ = wait.recv();
            Ok(())
        })
    });
    until("the other model in use", || other.state().loaded.is_some());
    let id = rig.read_text("No room.");
    let refused = NoRoom {
        needs: 5,
        busy: 1_998,
    };
    assert_eq!(rig.ended(id), Outcome::Failed(ReadError::NoRoom(refused)));
    assert_eq!(rig.cues(), [Cue::Accepted, Cue::Error]);
    assert_eq!(rig.model.status().no_room, Some(refused));
    assert_eq!(
        rig.model.status().state,
        State::Ready,
        "the model itself is fine"
    );
    drop(free);
    user.join().unwrap().unwrap();
    let id = rig.read_text("Room now.");
    assert_eq!(
        rig.model.status().no_room,
        None,
        "cleared by the next reading"
    );
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    drop(other);
    let _ = std::fs::remove_dir_all(&other_dir);
}

/// What a read of a model in `state` answers at once, and the cues.
fn refused_in(rig: &Rig, want: &State) -> (ReadError, Vec<Cue>) {
    until("the state", || rig.model.status().state == *want);
    rig.sources.copy("Not read.");
    let refusal = rig.read(Source::Clipboard).unwrap_err();
    assert!(!rig.reading());
    assert_eq!(
        rig.sounds.notices(),
        std::slice::from_ref(&refusal),
        "told once"
    );
    (refusal, rig.cues())
}

#[test]
fn each_unready_reason_refuses_the_reading_at_once_with_the_error_cue() {
    let refuses = |rig: &Rig, reason: Reason| {
        assert_eq!(
            refused_in(rig, &State::Unready(reason.clone())),
            (ReadError::Unready(reason.clone()), vec![Cue::Error]),
            "{reason:?}"
        );
        assert_eq!(rig.sources.clipboard_reads.load(Ordering::SeqCst), 0);
    };
    let (go, wait) = channel::<()>();
    let starting = Rig::with("unready-starting", true, move |deps| {
        deps.engine = Box::new(move || {
            let _ = wait.recv();
            Ok(FakeEngine::new(Arc::new(RealClock)))
        });
    });
    refuses(&starting, Reason::Starting);
    drop(go);

    let missing = Rig::with("unready-helper", true, |deps| {
        deps.engine = Box::new(|| Err(Error::HelperMissing("/app/toolcrab-tts".into())));
    });
    refuses(&missing, Reason::HelperMissing("/app/toolcrab-tts".into()));

    let failed = Rig::with("unready-engine", true, |deps| {
        deps.engine = Box::new(|| {
            Err(Error::Io {
                kind: std::io::ErrorKind::BrokenPipe,
                reason: "no pipe".into(),
            })
        });
    });
    refuses(
        &failed,
        Reason::EngineFailed(Fault::other("speech engine I/O: no pipe")),
    );

    refuses(
        &Rig::with("unready-no-model", false, |_| {}),
        Reason::NoModel,
    );

    let downloading = Rig::with("unready-downloading", false, |_| {});
    let (next, step) = channel();
    lock(&downloading.fetch.0).push(Step::Wait(step));
    until("the start", || {
        downloading.model.status().state == State::Unready(Reason::NoModel)
    });
    Model::download(&*downloading.model).unwrap();
    refuses(&downloading, Reason::Downloading { done: 1, total: 5 });
    drop(next);

    let broken = Rig::with("unready-download-failed", false, |_| {});
    lock(&broken.fetch.0).push(Step::Fail(DownloadError::Http(503)));
    until("the start", || {
        broken.model.status().state == State::Unready(Reason::NoModel)
    });
    Model::download(&*broken.model).unwrap();
    until("the failure", || {
        matches!(
            broken.model.status().state,
            State::Unready(Reason::DownloadFailed(_))
        )
    });
    let State::Unready(reason) = broken.model.status().state else {
        unreachable!()
    };
    refuses(&broken, reason);
}

#[test]
fn the_status_says_a_reading_runs_and_publishes_its_start_and_end() {
    let rig = Rig::new("status-reading");
    let id = rig.speaking();
    assert!(lock(&rig.published).iter().any(|status| status.reading));
    rig.open();
    rig.ended(id);
    assert!(!lock(&rig.published).last().unwrap().reading);
}

/// Makes the next `output` wait: `reached` hears when it is reached, and it opens once `go`
/// sends or is dropped.
fn hold_output(rig: &Rig) -> (Receiver<()>, Sender<()>) {
    let (reached, at) = channel();
    let (go, wait) = channel::<()>();
    *lock(&rig.sounds.on_output) = Some(Box::new(move || {
        let _ = reached.send(());
        let _ = wait.recv();
    }));
    (at, go)
}

fn reached(at: &Receiver<()>) {
    at.recv_timeout(Duration::from_secs(5))
        .expect("the output was not reached");
}

/// Waits until `holder` has `left` owners: each reading's thread is one until it ended.
fn owners(holder: &Arc<SpeechHolder<FakeEngine>>, left: usize) {
    until("the reading's thread", || Arc::strong_count(holder) == left);
}

#[test]
fn a_failure_after_a_stop_a_newer_reading_or_the_module_stop_is_never_told() {
    for case in ["stop", "newer", "module"] {
        let rig = Rig::new(&format!("untold-{case}"));
        let holder = rig.engine();
        rig.sounds.no_device.store(true, Ordering::SeqCst);
        let (at, go) = hold_output(&rig);
        let id = rig.read_text("Fails late.");
        reached(&at);
        let (outcome, cues, left) = match case {
            "stop" => {
                Model::stop_reading(&*rig.model, None);
                (Outcome::Stopped, vec![Cue::Accepted], 2)
            }
            "newer" => {
                let newer = rig.read_text("");
                assert_eq!(rig.ended(newer), Outcome::Failed(ReadError::EmptyClipboard));
                (
                    Outcome::Replaced,
                    vec![Cue::Accepted, Cue::NothingToRead],
                    2,
                )
            }
            _ => {
                rig.model.stop();
                (Outcome::Stopped, vec![Cue::Accepted], 1)
            }
        };
        drop(go);
        owners(&holder, left);
        assert_eq!(rig.outcome(id), outcome, "{case}");
        assert_eq!(rig.cues(), cues, "{case}: no error cue");
        assert!(rig.sounds.notices().is_empty(), "{case}: no notice");
        assert!(!rig.reading());
    }
}

#[test]
fn a_reading_replaced_while_its_output_opens_never_silences_the_newer_one() {
    let rig = Rig::new("replaced-at-floor");
    let holder = rig.engine();
    let (at, go) = hold_output(&rig);
    let old = rig.read_text("The old text.");
    reached(&at);
    rig.sounds.hold.store(true, Ordering::SeqCst);
    let newer = rig.read_text("The newer text.");
    until("the newer speech", || {
        rig.outcome(newer) == Outcome::Speaking { cut: false }
            && rig.arbiter.sounding() == Some(Voice::ReadAloud)
    });
    drop(go);
    owners(&holder, 3);
    assert_eq!(rig.outcome(old), Outcome::Replaced);
    assert_eq!(rig.arbiter.sounding(), Some(Voice::ReadAloud));
    assert_eq!(rig.outcome(newer), Outcome::Speaking { cut: false });
    assert_eq!(
        rig.sounds.running.load(Ordering::SeqCst),
        1,
        "the newer only"
    );
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.ended(newer), Outcome::Finished { cut: false });
    assert_eq!(rig.cues(), [Cue::Accepted, Cue::Accepted]);
    assert!(rig.sounds.notices().is_empty());
}

#[test]
fn a_reading_stopped_while_its_output_opens_never_silences_a_replay_already_playing() {
    let rig = Rig::new("stopped-at-floor");
    let holder = rig.engine();
    let replay = rig
        .arbiter
        .take(Voice::Replay, || Ok::<_, ()>("the replay"))
        .unwrap();
    let (at, go) = hold_output(&rig);
    let id = rig.read_text("Stopped before it sounds.");
    reached(&at);
    assert_eq!(Model::stop_reading(&*rig.model, None), Some(id));
    drop(go);
    owners(&holder, 2);
    assert!(replay.is_on(), "the stopped reading never took the floor");
    assert_eq!(rig.arbiter.sounding(), Some(Voice::Replay));
    assert_eq!(rig.outcome(id), Outcome::Stopped);
    assert_eq!(rig.sounds.running.load(Ordering::SeqCst), 0);
    assert_eq!(rig.cues(), [Cue::Accepted]);
}

/// Three units: all spoken while the first one plays.
const THREE: &str = "One.\n\nTwo.\n\nThree.";

#[test]
fn the_model_is_free_for_others_once_the_last_unit_is_spoken_while_the_rest_plays() {
    let rig = Rig::new("free-at-last-unit");
    let (other, other_dir) = other_holder(&rig, "free-at-last-unit-other", Keep::AtOnce);
    rig.sounds.hold.store(true, Ordering::SeqCst);
    let id = rig.read_text(THREE);
    until("the other model's load", || {
        rig.spoken().len() == 3 && other.run(&AtomicBool::new(false), |_| Ok(())).is_ok()
    });
    assert_eq!(rig.outcome(id), Outcome::Speaking { cut: false });
    assert!(!rig.loaded(), "the idle voice model gave way");
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(
        rig.engine().loader().0.loads(),
        1,
        "the rest played without it"
    );

    Model::set_keep(&*rig.model, Keep::AtOnce);
    rig.sounds.hold.store(true, Ordering::SeqCst);
    let id = rig.read_text(THREE);
    until("the unload while it plays", || {
        rig.spoken().len() == 6 && !rig.loaded()
    });
    assert_eq!(rig.outcome(id), Outcome::Speaking { cut: false });
    assert!(rig.reading());
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.engine().loader().0.loads(), 2, "one load per reading");
    assert_eq!(rig.cues(), [Cue::Accepted, Cue::Accepted]);
    drop(other);
    let _ = std::fs::remove_dir_all(&other_dir);
}

#[test]
fn a_recording_that_begins_while_the_source_is_read_drops_the_reading_before_its_cue() {
    let rig = Rig::new("record-at-source");
    let arbiter = rig.arbiter.clone();
    *lock(&rig.sources.on_read) = Some(Box::new(move || drop(arbiter.record())));
    let id = rig.read_text("Never read.");
    assert_eq!(rig.ended(id), Outcome::Stopped, "begun and ended");

    let (on, recording) = channel();
    let arbiter = rig.arbiter.clone();
    *lock(&rig.sources.on_read) = Some(Box::new(move || on.send(arbiter.record()).unwrap()));
    *lock(&rig.sources.selection) = Ok(Found::Text("Never read either.".into(), Vec::new()));
    let id = rig.read(Source::Selection).unwrap();
    assert_eq!(rig.ended(id), Outcome::Stopped, "still on");
    let recording = recording.recv().unwrap();
    assert!(rig.cues().is_empty(), "{:?}", rig.cues());
    assert!(rig.sounds.notices().is_empty());
    assert_eq!(rig.engine().loader().0.loads(), 0, "no load");
    assert!(rig.spoken().is_empty());
    assert_eq!(rig.sounds.opened.load(Ordering::SeqCst), 0);
    drop(recording);

    let id = rig.read_text("Read now.");
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.cues(), [Cue::Accepted]);
}

#[test]
fn a_refusal_outside_read_stops_the_reading_that_runs_then_tells() {
    let rig = Rig::new("refuse-stops");
    Model::refuse(&*rig.model, ReadError::FocusStayed);
    assert_eq!(rig.cues(), [Cue::Error], "none runs: told all the same");
    lock(&rig.sounds.cues).clear();
    lock(&rig.sounds.notices).clear();

    let id = rig.speaking();
    Model::refuse(&*rig.model, ReadError::FocusStayed);
    assert!(!rig.reading(), "at once");
    assert_eq!(rig.outcome(id), Outcome::Stopped);
    assert_eq!(rig.cues(), [Cue::Accepted, Cue::Error]);
    assert_eq!(rig.sounds.notices(), [ReadError::FocusStayed]);
    rig.silent();
    rig.open();
    until("the second unit's end", || !rig.engine().state().busy);
    assert_eq!(rig.spoken().len(), 2, "nothing after the refusal");
    assert_eq!(
        rig.cues(),
        [Cue::Accepted, Cue::Error],
        "the stop itself is silent"
    );
}

mod blocks;
mod controls;
mod ducking;
mod sample_recording;
mod seek;
mod stall;
mod start;

#[test]
fn the_voice_gets_the_number_words_of_the_readings_portuguese() {
    let rig = Rig::new("portuguese-numbers");
    let text = "A minha irmã Maria tem 16 anos e vive em Lisboa.";
    rig.sources.copy(text);
    for (portuguese, word) in [
        (Portuguese::Brazil, "dezesseis"),
        (Portuguese::Portugal, "dezasseis"),
    ] {
        let want = text.replace("16", word);
        let reading = Reading {
            source: Source::Clipboard,
            speed: 1.0,
            language: Language::Pt,
            portuguese,
            voices: Chosen::default(),
        };
        let id = Model::read(&*rig.model, reading).unwrap();
        assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
        let units = rig.engine().loader().0.units();
        assert_eq!(units.last().unwrap().text, want);

        let sample = sample_pieces(text, Language::Pt, portuguese);
        assert_eq!(sample.len(), 1);
        assert_eq!(sample[0].text, want, "a sample");
    }
}
