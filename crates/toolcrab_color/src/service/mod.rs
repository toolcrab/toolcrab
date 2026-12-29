//! The colour picker's logic: colour maths, formats, the `[color]` settings, the history and
//! the state the commands and the UI share. Must not import gpui.

pub mod color;
pub mod format;
pub mod history;
pub mod settings;

use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::Result;
use serde_json::{Value, json};
use toolcrab_core::fault::Cause;
use toolcrab_core::notice::{Glyph, Label, Notice, Notifier, Priority};
use toolcrab_platform::{
    ColorPickFailure, ColorPickProblem, Pasteboard, PasteboardContent, RichText, Unsupported,
};
use toolcrab_ui::i18n::{locale, text_in};
use toolcrab_ui::key;

use color::Rgb;
use format::{Format, print};
use history::{History, Store};
use settings::ColorSettings;

/// The kind of the "picked" notice, also the one saying why a pick failed.
pub const PICKED_NOTICE: &str = "color.picked";

/// What a pick ends with; it may run on any thread.
pub type OnPicked = Box<dyn FnOnce(Result<Option<Rgb>, ColorPickFailure>) + Send>;

/// Shows the loupe and calls back once with the picked colour, `None` on cancel, or why the
/// pick failed.
pub trait Picker {
    fn pick(&self, on_done: OnPicked) -> Result<()>;
}

/// The system loupe.
pub struct SystemPicker;

impl Picker for SystemPicker {
    fn pick(&self, on_done: OnPicked) -> Result<()> {
        toolcrab_platform::pick_color(Box::new(move |picked| {
            on_done(picked.map(|picked| picked.map(|[r, g, b]| Rgb::from_unit(r, g, b))));
        }))
    }
}

/// Where a pick stands. Each pick has a number, so a caller can ask about its own pick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickState {
    Idle,
    Picking(u64),
    Done(u64, Option<Rgb>),
    Failed(u64, ColorPickFailure),
}

/// Called after anything changed, on the thread that changed it.
pub type OnChange = Arc<dyn Fn() + Send + Sync>;

struct State {
    current: Option<Rgb>,
    history: History,
    settings: ColorSettings,
    pick: PickState,
    picks: u64,
}

/// The state the commands and the UI share; lives as long as the feature.
pub struct Shared {
    state: Mutex<State>,
    store: Mutex<Option<Store>>,
    writer: Mutex<Option<Box<dyn Pasteboard>>>,
    notifier: Mutex<Notifier>,
    on_change: Mutex<Option<OnChange>>,
}

impl Default for Shared {
    fn default() -> Self {
        let settings = ColorSettings::default();
        Self {
            state: Mutex::new(State {
                current: None,
                history: History::new(Vec::new(), settings.history_limit()),
                settings,
                pick: PickState::Idle,
                picks: 0,
            }),
            store: Mutex::new(None),
            writer: Mutex::new(None),
            notifier: Mutex::new(Notifier::default()),
            on_change: Mutex::new(None),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Shared {
    /// Shows `colors`, newest first, as the history.
    #[cfg(test)]
    pub(crate) fn load(&self, colors: Vec<Rgb>) {
        let limit = lock(&self.state).settings.history_limit();
        lock(&self.state).history = History::new(colors, limit);
    }

    pub fn set_notifier(&self, notifier: Notifier) {
        *lock(&self.notifier) = notifier;
    }

    pub fn set_on_change(&self, on_change: OnChange) {
        *lock(&self.on_change) = Some(on_change);
    }

    fn notify(&self) {
        let on_change = lock(&self.on_change).clone();
        if let Some(on_change) = on_change {
            on_change();
        }
    }

    /// Starts using `store` (loading its history) and `writer` for copies.
    pub fn start(&self, store: Store, writer: Box<dyn Pasteboard>) {
        let colors = store.load().unwrap_or_else(|error| {
            log::warn!("the colour history starts empty: {error:#}");
            Vec::new()
        });
        {
            let mut state = lock(&self.state);
            let limit = state.settings.history_limit();
            state.history = History::new(colors, limit);
        }
        *lock(&self.store) = Some(store);
        *lock(&self.writer) = Some(writer);
        self.notify();
    }

    /// Stops writing; the history in memory goes, the file stays.
    pub fn stop(&self) {
        *lock(&self.store) = None;
        *lock(&self.writer) = None;
        {
            let mut state = lock(&self.state);
            state.current = None;
            state.history.clear();
            state.pick = PickState::Idle;
        }
        self.notify();
    }

    pub fn is_running(&self) -> bool {
        lock(&self.writer).is_some()
    }

    pub fn settings(&self) -> ColorSettings {
        lock(&self.state).settings.clone()
    }

    /// Applies new `[color]` settings (a lower history limit drops the oldest at once).
    pub fn set_settings(&self, settings: ColorSettings) {
        let shrunk = {
            let mut state = lock(&self.state);
            let before = state.history.colors().len();
            state.history.set_limit(settings.history_limit());
            state.settings = settings;
            state.history.colors().len() != before
        };
        if shrunk {
            self.save();
        }
        self.notify();
    }

    pub fn current(&self) -> Option<Rgb> {
        lock(&self.state).current
    }

    pub fn history(&self) -> Vec<Rgb> {
        lock(&self.state).history.colors().to_vec()
    }

    pub fn pick_state(&self) -> PickState {
        lock(&self.state).pick.clone()
    }

    /// `color` in every listed format, in order, with its name and text.
    pub fn formatted(&self, color: Rgb) -> Vec<(Format, String)> {
        let settings = self.settings();
        let style = settings.style();
        settings
            .formats()
            .into_iter()
            .map(|format| (format, print(color, format, style)))
            .collect()
    }

    /// `{ hex, formats: { name: text } }`.
    pub fn describe(&self, color: Rgb) -> Value {
        let formats: serde_json::Map<String, Value> = self
            .formatted(color)
            .into_iter()
            .map(|(format, text)| (format.name().to_string(), Value::String(text)))
            .collect();
        json!({
            "hex": print(color, Format::Hex, format::Style::default()),
            "formats": formats,
        })
    }

    /// Makes `color` the current one (without adding it to the history).
    pub fn set_current(&self, color: Rgb) {
        lock(&self.state).current = Some(color);
        self.notify();
    }

    /// True when it was in the history.
    pub fn remove(&self, color: Rgb) -> bool {
        let removed = lock(&self.state).history.remove(color);
        if removed {
            self.save();
            self.notify();
        }
        removed
    }

    /// Empties the history; how many went.
    pub fn clear(&self) -> usize {
        let removed = lock(&self.state).history.clear();
        self.save();
        self.notify();
        removed
    }

    /// Copies `color` as text in `format` (the copy format when `None`); returns the text.
    pub fn copy(&self, color: Rgb, format: Option<Format>) -> Result<String> {
        let settings = self.settings();
        let text = print(
            color,
            format.unwrap_or_else(|| settings.copy_format()),
            settings.style(),
        );
        let writer = lock(&self.writer);
        let Some(writer) = writer.as_ref() else {
            anyhow::bail!("the colour picker is not running");
        };
        writer.write(
            &PasteboardContent::Text(text.clone()),
            &RichText::default(),
            false,
        )?;
        Ok(text)
    }

    /// Starts a pick with `picker`, or joins the one already running; returns its number. One that
    /// cannot start ends as a failed one does, and the error, already logged, says why too.
    pub fn pick(self: &Arc<Self>, picker: &dyn Picker) -> Result<u64> {
        let number = {
            let mut state = lock(&self.state);
            if let PickState::Picking(number) = state.pick {
                return Ok(number);
            }
            state.picks += 1;
            state.pick = PickState::Picking(state.picks);
            state.picks
        };
        let shared = self.clone();
        let started = picker.pick(Box::new(move |picked| shared.finish(number, picked)));
        if let Err(error) = started {
            self.fail(number, start_failure(&error));
            return Err(error);
        }
        self.notify();
        Ok(number)
    }

    /// The end of pick `number`: a picked colour becomes current, goes on top of the
    /// history, is copied in the copy format and shown in a notice. A cancel changes nothing;
    /// a failure changes nothing but says why in a notice.
    fn finish(&self, number: u64, picked: Result<Option<Rgb>, ColorPickFailure>) {
        let picked = match picked {
            Ok(picked) => picked,
            Err(failure) => return self.fail(number, failure),
        };
        {
            let mut state = lock(&self.state);
            if state.pick != PickState::Picking(number) {
                return;
            }
            state.pick = PickState::Done(number, picked);
            if let Some(color) = picked {
                state.current = Some(color);
                state.history.push(color);
            }
        }
        if let Some(color) = picked {
            self.save();
            match self.copy(color, None) {
                Ok(text) => {
                    let notice = Notice {
                        priority: Priority::High,
                        ..Notice::new(PICKED_NOTICE, Glyph::Swatch(color.to_u32()), text)
                    };
                    lock(&self.notifier).notice(notice);
                }
                Err(error) => log::error!("the picked colour was not copied: {error:#}"),
            }
        }
        self.notify();
    }

    fn fail(&self, number: u64, failure: ColorPickFailure) {
        let reason = failure_reason_in(&locale(), failure.problem);
        {
            let mut state = lock(&self.state);
            if state.pick != PickState::Picking(number) {
                return;
            }
            state.pick = PickState::Failed(number, failure);
        }
        let text = Label::key("color.section.pick_failed").arg("reason", reason);
        let notice = Notice {
            priority: Priority::High,
            ..Notice::new(PICKED_NOTICE, Glyph::Pipette, text)
        };
        lock(&self.notifier).notice(notice);
        self.notify();
    }

    fn save(&self) {
        let store = lock(&self.store).clone();
        if let Some(store) = store
            && let Err(error) = store.save(&self.history())
        {
            log::error!("cannot save the colour history: {error:#}");
        }
    }
}

/// Why a pick could not start; the detail is also logged.
fn start_failure(error: &anyhow::Error) -> ColorPickFailure {
    let unsupported = || {
        error
            .is::<Unsupported>()
            .then_some(ColorPickProblem::NoPicker)
    };
    let failure = ColorPickFailure {
        problem: error.downcast_ref().copied().or_else(unsupported),
        detail: format!("{error:#}"),
    };
    log::warn!("the colour pick did not start: {}", failure.detail);
    failure
}

/// The whole sentence about a pick that failed, in the language `locale`.
pub fn failure_sentence_in(locale: &str, problem: Option<ColorPickProblem>) -> String {
    let reason = failure_reason_in(locale, problem);
    text_in(
        locale,
        key!("color.section.pick_failed"),
        &[("reason", &reason)],
    )
}

/// Why a pick failed and what to do, in the language `locale`. It follows the lead-in of
/// `color.section.pick_failed`.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
fn failure_reason_in(locale: &str, problem: Option<ColorPickProblem>) -> String {
    let key = match problem {
        Some(ColorPickProblem::NoPicker) => key!("color.section.pick_no_picker"),
        Some(ColorPickProblem::Refused) => key!("color.section.pick_refused"),
        None => return toolcrab_ui::fault::reason_in(locale, Cause::Other),
    };
    text_in(locale, key, &[])
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use toolcrab_core::notice::Glance;
    use toolcrab_core::testing::TempDir;
    use toolcrab_platform::PasteboardRead;

    /// A pasteboard that keeps what was written.
    #[derive(Clone, Default)]
    pub(crate) struct FakePasteboard(pub Arc<Mutex<Vec<String>>>);

    impl Pasteboard for FakePasteboard {
        fn change_count(&self) -> i64 {
            self.0.lock().unwrap().len() as i64
        }
        fn read(&self) -> Result<PasteboardRead> {
            Ok(PasteboardRead::Empty)
        }
        fn write(&self, content: &PasteboardContent, _: &RichText, _: bool) -> Result<()> {
            if let PasteboardContent::Text(text) = content {
                self.0.lock().unwrap().push(text.clone());
            }
            Ok(())
        }
    }

    /// A loupe the test finishes by hand.
    #[derive(Clone, Default)]
    pub(crate) struct FakePicker(pub Rc<RefCell<Vec<OnPicked>>>);

    impl FakePicker {
        pub fn finish(&self, picked: Option<Rgb>) {
            self.end(Ok(picked));
        }

        pub fn end(&self, answer: Result<Option<Rgb>, ColorPickFailure>) {
            let on_done = self.0.borrow_mut().remove(0);
            on_done(answer);
        }
    }

    /// A loupe that cannot start, with the error it gives.
    pub(crate) struct BrokenPicker(pub StartError);

    type StartError = fn() -> anyhow::Error;

    impl Picker for BrokenPicker {
        fn pick(&self, _: OnPicked) -> Result<()> {
            Err(self.0())
        }
    }

    pub(crate) fn failure(problem: Option<ColorPickProblem>, detail: &str) -> ColorPickFailure {
        ColorPickFailure {
            problem,
            detail: detail.into(),
        }
    }

    const PROBLEMS: [Option<ColorPickProblem>; 3] = [
        Some(ColorPickProblem::NoPicker),
        Some(ColorPickProblem::Refused),
        None,
    ];

    impl Picker for FakePicker {
        fn pick(&self, on_done: OnPicked) -> Result<()> {
            self.0.borrow_mut().push(on_done);
            Ok(())
        }
    }

    pub(crate) fn running(dir: &TempDir) -> (Arc<Shared>, FakePasteboard, Arc<Mutex<Vec<Notice>>>) {
        let shared = Arc::new(Shared::default());
        let pasteboard = FakePasteboard::default();
        let notifier = Notifier::default();
        let notices: Arc<Mutex<Vec<Notice>>> = Arc::default();
        let sink = notices.clone();
        notifier.connect(Box::new(move |glance| {
            if let Glance::Notice(notice) = glance {
                sink.lock().unwrap().push(notice);
            }
        }));
        shared.set_notifier(notifier);
        shared.start(
            Store::new(dir.path().to_path_buf()),
            Box::new(pasteboard.clone()),
        );
        (shared, pasteboard, notices)
    }

    const BLUE: Rgb = Rgb::new(30, 144, 255);

    #[test]
    fn a_pick_becomes_current_goes_on_top_is_copied_and_noticed() {
        let dir = TempDir::new("color-pick");
        let (shared, pasteboard, notices) = running(&dir);
        let picker = FakePicker::default();
        let number = shared.pick(&picker).unwrap();
        assert_eq!(shared.pick_state(), PickState::Picking(number));
        assert_eq!(
            shared.pick(&picker).unwrap(),
            number,
            "a second call joins the pick"
        );
        assert_eq!(picker.0.borrow().len(), 1, "one loupe");
        picker.finish(Some(BLUE));
        assert_eq!(shared.pick_state(), PickState::Done(number, Some(BLUE)));
        assert_eq!(shared.current(), Some(BLUE));
        assert_eq!(shared.history(), [BLUE]);
        assert_eq!(*pasteboard.0.lock().unwrap(), ["#1e90ff"]);
        let notices = notices.lock().unwrap();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].text, "#1e90ff");
        assert_eq!(notices[0].glyph, Glyph::Swatch(0x1e90ff));
        assert_eq!(
            notices[0].priority,
            Priority::High,
            "a Copied notice right after does not hide it"
        );
        assert_eq!(
            Store::new(dir.path().to_path_buf()).load().unwrap(),
            [BLUE],
            "saved"
        );
    }

    #[test]
    fn a_pick_that_ends_on_another_thread_is_kept_and_copied() {
        let dir = TempDir::new("color-thread");
        let (shared, pasteboard, notices) = running(&dir);
        let picker = FakePicker::default();
        let number = shared.pick(&picker).unwrap();
        let on_done = picker.0.borrow_mut().remove(0);
        std::thread::spawn(move || on_done(Ok(Some(BLUE))))
            .join()
            .unwrap();
        assert_eq!(shared.pick_state(), PickState::Done(number, Some(BLUE)));
        assert_eq!(shared.history(), [BLUE]);
        assert_eq!(*pasteboard.0.lock().unwrap(), ["#1e90ff"]);
        assert_eq!(notices.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_cancel_changes_nothing() {
        let dir = TempDir::new("color-cancel");
        let (shared, pasteboard, notices) = running(&dir);
        shared.set_current(Rgb::BLACK);
        let picker = FakePicker::default();
        let number = shared.pick(&picker).unwrap();
        picker.finish(None);
        assert_eq!(shared.pick_state(), PickState::Done(number, None));
        assert_eq!(shared.current(), Some(Rgb::BLACK));
        assert!(shared.history().is_empty());
        assert!(pasteboard.0.lock().unwrap().is_empty());
        assert!(notices.lock().unwrap().is_empty());
        assert_eq!(
            shared.pick(&picker).unwrap(),
            number + 1,
            "the next pick has a new number"
        );
    }

    #[test]
    fn a_failed_pick_changes_nothing_but_says_why() {
        const RAW: &str = "Portal request failed: denied (os error 13)";
        for (problem, sentence) in PROBLEMS.into_iter().zip([
            "The colour was not picked: this desktop offers no colour picker. Type or paste the \
             colour instead.",
            "The colour was not picked: the desktop refused it or could not do it. Try again.",
            "The colour was not picked: something unexpected went wrong. Try again; the log says \
             why.",
        ]) {
            let dir = TempDir::new("color-failed");
            let (shared, pasteboard, notices) = running(&dir);
            shared.set_current(Rgb::BLACK);
            let picker = FakePicker::default();
            let number = shared.pick(&picker).unwrap();
            picker.end(Err(failure(problem, RAW)));
            assert_eq!(
                shared.pick_state(),
                PickState::Failed(number, failure(problem, RAW)),
                "the raw detail stays for an agent"
            );
            assert_eq!(shared.current(), Some(Rgb::BLACK));
            assert!(shared.history().is_empty());
            assert!(pasteboard.0.lock().unwrap().is_empty());
            let notices = notices.lock().unwrap();
            assert_eq!(notices.len(), 1);
            assert_eq!(notices[0].kind, PICKED_NOTICE);
            assert_eq!(notices[0].glyph, Glyph::Pipette);
            assert_eq!(toolcrab_ui::i18n::label_text(&notices[0].text), sentence);
            assert_eq!(notices[0].priority, Priority::High);
            drop(notices);
            assert_eq!(
                shared.pick(&picker).unwrap(),
                number + 1,
                "a failed pick can be retried"
            );
        }
    }

    #[test]
    fn a_pick_that_cannot_start_ends_as_a_failed_one_with_its_cause() {
        let causes: [(StartError, _, &str); 4] = [
            (
                || Unsupported("picking a colour").into(),
                Some(ColorPickProblem::NoPicker),
                "not available on this system: picking a colour",
            ),
            (
                || anyhow::Error::from(Unsupported("picking a colour")).context("no loupe"),
                Some(ColorPickProblem::NoPicker),
                "no loupe: not available on this system: picking a colour",
            ),
            (
                || anyhow::anyhow!("denied").context(ColorPickProblem::Refused),
                Some(ColorPickProblem::Refused),
                "the desktop refused the colour pick: denied",
            ),
            (
                || anyhow::anyhow!("os error 35").context("cannot start the thread"),
                None,
                "cannot start the thread: os error 35",
            ),
        ];
        for (error, problem, detail) in causes {
            let dir = TempDir::new("color-no-start");
            let (shared, pasteboard, notices) = running(&dir);
            shared.set_current(BLUE);
            let changes = Arc::new(Mutex::new(Vec::new()));
            let (seen, weak) = (changes.clone(), Arc::downgrade(&shared));
            shared.set_on_change(Arc::new(move || {
                seen.lock()
                    .unwrap()
                    .extend(weak.upgrade().map(|shared| shared.pick_state()));
            }));
            let given = shared.pick(&BrokenPicker(error)).unwrap_err();
            assert_eq!(format!("{given:#}"), detail, "the caller's own answer");
            let failed = PickState::Failed(1, failure(problem, detail));
            assert_eq!(shared.pick_state(), failed);
            assert_eq!(*changes.lock().unwrap(), [failed], "the section is told");
            assert_eq!(shared.current(), Some(BLUE));
            assert!(shared.history().is_empty());
            assert!(pasteboard.0.lock().unwrap().is_empty());
            let texts: Vec<String> = notices
                .lock()
                .unwrap()
                .iter()
                .map(|notice| toolcrab_ui::i18n::label_text(&notice.text))
                .collect();
            assert_eq!(texts, [failure_sentence_in("en", problem)]);
            let picker = FakePicker::default();
            assert_eq!(shared.pick(&picker).unwrap(), 2, "it can be tried again");
            assert_eq!(shared.pick_state(), PickState::Picking(2));
        }
    }

    #[test]
    fn each_failure_has_a_sentence_of_its_own_in_each_language() {
        for language in toolcrab_ui::i18n::LANGUAGES {
            let code = language.code;
            let texts = PROBLEMS.map(|problem| failure_reason_in(code, problem));
            for (n, (problem, text)) in PROBLEMS.into_iter().zip(&texts).enumerate() {
                assert!(text.ends_with(['.', '。']), "{code}: {text}");
                assert_eq!(text.trim(), text, "{code}: {problem:?} has outer spaces");
                for raw in ["%{", "color.section", "os error", "ortal"] {
                    assert!(!text.contains(raw), "{code}: {text}");
                }
                assert!(!texts[..n].contains(text), "{code}: {text} twice");
                assert!(
                    code == "en" || *text != failure_reason_in("en", problem),
                    "{text} untranslated in {code}"
                );
                let whole = failure_sentence_in(code, problem);
                assert!(whole.ends_with(text.as_str()), "{code}: {whole}");
                assert_ne!(whole, *text, "{code}: no lead-in");
            }
        }
    }

    #[test]
    fn a_late_answer_to_a_stopped_pick_is_ignored() {
        let dir = TempDir::new("color-stale");
        let (shared, pasteboard, notices) = running(&dir);
        let picker = FakePicker::default();
        for answer in [Ok(Some(BLUE)), Ok(None), Err(failure(None, "too late"))] {
            shared.pick(&picker).unwrap();
            let stale = picker.0.borrow_mut().remove(0);
            shared.stop();
            shared.start(
                Store::new(dir.path().to_path_buf()),
                Box::new(pasteboard.clone()),
            );
            let current = shared.pick(&picker).unwrap();
            stale(answer.clone());
            assert_eq!(
                shared.pick_state(),
                PickState::Picking(current),
                "{answer:?}"
            );
            assert!(shared.history().is_empty(), "{answer:?}");
            assert!(pasteboard.0.lock().unwrap().is_empty(), "{answer:?}");
            assert!(notices.lock().unwrap().is_empty(), "{answer:?}");
            picker.finish(None);
        }
    }

    #[test]
    fn the_copy_format_and_style_follow_the_settings() {
        let dir = TempDir::new("color-copy");
        let (shared, pasteboard, _) = running(&dir);
        shared.set_settings(ColorSettings {
            copy_format: "rgb".into(),
            legacy_commas: true,
            ..ColorSettings::default()
        });
        let picker = FakePicker::default();
        shared.pick(&picker).unwrap();
        picker.finish(Some(BLUE));
        assert_eq!(*pasteboard.0.lock().unwrap(), ["rgb(30, 144, 255)"]);
        assert_eq!(shared.copy(BLUE, Some(Format::Hex)).unwrap(), "#1e90ff");
    }

    #[test]
    fn a_lower_limit_trims_and_saves_the_history() {
        let dir = TempDir::new("color-limit");
        let (shared, _, _) = running(&dir);
        let picker = FakePicker::default();
        for level in 1..=4 {
            shared.pick(&picker).unwrap();
            picker.finish(Some(Rgb::new(level, level, level)));
        }
        shared.set_settings(ColorSettings {
            history_limit: 2,
            ..ColorSettings::default()
        });
        assert_eq!(shared.history(), [Rgb::new(4, 4, 4), Rgb::new(3, 3, 3)]);
        assert_eq!(
            Store::new(dir.path().to_path_buf()).load().unwrap().len(),
            2
        );
        assert!(shared.remove(Rgb::new(4, 4, 4)));
        assert_eq!(shared.clear(), 1);
        assert!(
            Store::new(dir.path().to_path_buf())
                .load()
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_limit_the_user_did_not_choose_drops_no_colour_and_a_chosen_one_does() {
        let dir = TempDir::new("color-limit-unchosen");
        let colors: Vec<Rgb> = (0..120)
            .map(|level| Rgb::new(level, level, level))
            .collect();
        Store::new(dir.path().to_path_buf()).save(&colors).unwrap();
        let fallback = toolcrab_core::Settings::default();
        let shared = Arc::new(Shared::default());
        shared.set_settings(ColorSettings::default().keep_unless_chosen(false, &fallback));
        shared.start(
            Store::new(dir.path().to_path_buf()),
            Box::new(FakePasteboard::default()),
        );
        assert_eq!(shared.history().len(), 120, "a config that failed to load");
        let picker = FakePicker::default();
        shared.pick(&picker).unwrap();
        picker.finish(Some(BLUE));
        let saved = || Store::new(dir.path().to_path_buf()).load().unwrap().len();
        assert_eq!(saved(), 121, "a pick saves them all");
        let mut chosen = fallback.clone();
        chosen.set_key(crate::ID, "history_limit", 100);
        shared.set_settings(
            ColorSettings {
                history_limit: 100,
                ..ColorSettings::default()
            }
            .keep_unless_chosen(false, &chosen),
        );
        assert_eq!(
            (shared.history().len(), saved()),
            (100, 100),
            "chosen since"
        );
    }

    #[test]
    fn a_stopped_picker_copies_nothing() {
        let shared = Shared::default();
        assert!(shared.copy(BLUE, None).is_err());
        assert!(!shared.is_running());
    }
}
