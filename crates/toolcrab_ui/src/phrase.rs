//! Hears one short spoken phrase for a field of any feature: the feature that can hear installs
//! [`Phrases`], a view keeps a [`Phrase`] beside its field and gets only what its own click heard.
//! While the speech model is not there, [`Phrase`] also says what the view's [`Line`] tells of its
//! download, in the words every such view shares.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{App, ClickEvent, Global, Subscription, Task};
pub use toolcrab_fetch::set::{DownloadFailure, FailureCause, ModelState};

use crate::i18n::{bytes, percent};
use crate::model_block::{failure_reason, share};
use crate::t;

/// How long the line that says the speech model is ready stays.
pub const READY_FOR: Duration = Duration::from_secs(6);

/// Whether phrases can be heard now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Offer {
    /// The feature that hears is off.
    Absent,
    /// The speech model is missing first; [`PhraseSource::set_up`] downloads it.
    NeedsSetup(Setup),
    Ready,
}

/// Where the speech model is while phrases cannot be heard without it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setup {
    /// Not there; its whole download takes `bytes`.
    Missing { bytes: u64 },
    /// So much of the download is done, `0..=100`; 100 only when all of it is.
    Downloading { percent: u8 },
    /// The last download failed.
    Failed(DownloadFailure),
}

impl Setup {
    /// That of a model in `state` whose download fetches `bytes`; `None` when it is ready.
    pub fn of(state: &ModelState, bytes: u64) -> Option<Self> {
        Some(match state {
            ModelState::Ready => return None,
            ModelState::Missing => Self::Missing { bytes },
            ModelState::Downloading { done, total } => Self::Downloading {
                percent: (share(*done, *total) * 100.0).floor() as u8,
            },
            ModelState::Failed(why) => Self::Failed(why.clone()),
        })
    }

    fn line(self) -> Line {
        let progress = |done: u8| t!("ui.phrase.downloading", percent = percent(f64::from(done)));
        let (text, button) = match &self {
            Self::Missing { bytes: size } => (
                t!("ui.phrase.missing", size = bytes(*size)),
                SetupButton::Download,
            ),
            Self::Downloading { percent: done } => (progress(*done), SetupButton::Cancel),
            Self::Failed(why) => (
                t!("settings.model.failed", reason = failure_reason(why)),
                SetupButton::Retry,
            ),
        };
        let (widest, spoken) = match self {
            Self::Downloading { percent } => {
                (Some(progress(100)), Some(progress(spoken_percent(percent))))
            }
            _ => (None, None),
        };
        let detail = match self {
            Self::Failed(why) => Some(why.detail).filter(|detail| !detail.trim().is_empty()),
            _ => None,
        };
        Line {
            text,
            widest,
            spoken,
            detail,
            is_failure: button == SetupButton::Retry,
            button: Some(button),
        }
    }
}

/// The percent in the line's accessible label while `percent` shows: the whole ten below it, 100
/// only at 100. The app does not announce it; whether a change is spoken is up to the screen
/// reader.
fn spoken_percent(percent: u8) -> u8 {
    percent - percent % 10
}

/// What a view shows beside its field about hearing, localised.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    /// The widest that a `text` which counts gets. Measure this one, so that the line's size does
    /// not change with each step.
    pub widest: Option<String>,
    /// What a `text` which counts is for a screen reader; it changes in coarser steps. Read it
    /// with [`Line::label`].
    pub spoken: Option<String>,
    /// A failure's error as written (English, technical), for the text's tooltip.
    pub detail: Option<String>,
    pub is_failure: bool,
    /// The one button at the line's end.
    pub button: Option<SetupButton>,
}

impl Line {
    /// The accessible name.
    pub fn label(&self) -> &str {
        self.spoken.as_ref().unwrap_or(&self.text)
    }
}

/// The button of a [`Line`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupButton {
    Download,
    Cancel,
    Retry,
}

impl SetupButton {
    pub fn label(self) -> String {
        match self {
            Self::Download => t!("settings.model.download"),
            Self::Cancel => t!("settings.model.cancel"),
            Self::Retry => t!("settings.model.retry"),
        }
    }

    /// Does what the button drawn with this label says, whatever the state is by now. The second
    /// click of a double click does nothing: Cancel may stand under it by then.
    pub fn click(self, event: &ClickEvent, cx: &mut App) {
        if event.click_count() > 1 {
            return;
        }
        let Some(source) = source(cx) else {
            return;
        };
        match self {
            Self::Download | Self::Retry => source.set_up(cx),
            Self::Cancel => source.cancel_set_up(cx),
        }
    }
}

/// Where the phrase of one owner is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hearing {
    Listening,
    Decoding,
    /// The text heard, or why there is none, localised.
    Done(Result<String, String>),
    /// Cancelled, or replaced by something else; it never gets a result.
    Dropped,
}

/// Hears phrases, one at a time in the whole app. Views use it through [`Phrase`].
pub trait PhraseSource {
    fn offer(&self, cx: &App) -> Offer;
    /// Starts the download of what is missing, the same one the feature's settings start.
    fn set_up(&self, cx: &mut App);
    /// Stops that download, wherever it was started.
    fn cancel_set_up(&self, cx: &mut App);
    /// Starts to listen for a new owner; the error says why not, localised. A start refused
    /// later (another phrase or a dictation runs) comes as the owner's [`Hearing::Done`].
    fn start(&self, cx: &mut App) -> Result<u64, String>;
    fn hearing(&self, owner: u64, cx: &App) -> Hearing;
    /// Ends `owner`'s listening early; what was heard is decoded.
    fn stop(&self, owner: u64, cx: &mut App);
    /// Drops `owner`'s phrase and its text; nobody else's.
    fn cancel(&self, owner: u64, cx: &mut App);
    /// Calls `on_change` when an offer or a phrase may have changed.
    fn observe(&self, on_change: Rc<dyn Fn(&mut App)>, cx: &mut App) -> Option<Subscription>;
}

/// The app's phrase source, installed by the feature that hears.
pub struct Phrases(pub Rc<dyn PhraseSource>);

impl Global for Phrases {}

/// The installed source; `None` while no feature installed one.
pub fn source(cx: &App) -> Option<Rc<dyn PhraseSource>> {
    cx.try_global::<Phrases>().map(|phrases| phrases.0.clone())
}

/// What a view's microphone button shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mic {
    /// No button.
    Absent,
    /// The speech model is missing or its download failed; a click shows the line about it.
    NeedsSetup,
    /// The speech model downloads; a click shows the line about it.
    SettingUp,
    /// A click starts to listen.
    Idle,
    /// A click stops the listening.
    Listening,
    Decoding,
}

impl Mic {
    /// The button's tooltip and name while the speech model is not there; `None` in the other
    /// states, where the view says what a click is for.
    pub fn setup_label(self) -> Option<String> {
        match self {
            Self::NeedsSetup => Some(t!("ui.phrase.missing_label")),
            Self::SettingUp => Some(t!("ui.phrase.downloading_label")),
            _ => None,
        }
    }
}

/// One view's way to hear a phrase. Call [`Phrase::take`] and [`Phrase::follow`] on each
/// [`PhraseSource::observe`] change, and [`Phrase::cancel`] when the view closes
/// (`Context::on_release`): dropping it does not end the listening. A view that shows
/// [`Phrase::line`] calls [`Phrase::put_away`] when it closes and [`Phrase::go_on`] when the user
/// types.
#[derive(Default)]
pub struct Phrase {
    /// The start whose result is still awaited.
    owner: Option<u64>,
    shown: Shown,
}

/// The line about the speech model that one view shows.
#[derive(Default)]
enum Shown {
    #[default]
    Nothing,
    /// What the offer says, since a click asked for it.
    Setup,
    /// That the model is ready, until it `ended`.
    Ready {
        ended: Rc<Cell<bool>>,
        _end: Task<()>,
    },
}

impl Shown {
    /// That the model is ready, until `time` is over; `redraw` is called then.
    fn ready(time: Task<()>, redraw: impl FnOnce(&mut App) + 'static, cx: &App) -> Self {
        let ended = Rc::new(Cell::new(false));
        let is_over = ended.clone();
        let _end = cx.spawn(async move |cx| {
            time.await;
            is_over.set(true);
            cx.update(redraw);
        });
        Self::Ready { ended, _end }
    }
}

impl Phrase {
    /// The button now; another view's phrase does not show here.
    pub fn mic(&self, cx: &App) -> Mic {
        let Some(source) = source(cx) else {
            return Mic::Absent;
        };
        match source.offer(cx) {
            Offer::Absent => Mic::Absent,
            Offer::NeedsSetup(Setup::Downloading { .. }) => Mic::SettingUp,
            Offer::NeedsSetup(_) => Mic::NeedsSetup,
            Offer::Ready => match self.owner.map(|owner| source.hearing(owner, cx)) {
                Some(Hearing::Listening) => Mic::Listening,
                Some(Hearing::Decoding) => Mic::Decoding,
                Some(Hearing::Done(_) | Hearing::Dropped) | None => Mic::Idle,
            },
        }
    }

    /// The button's click, as [`Mic`] says; the error is why it cannot listen, localised.
    pub fn click(&mut self, cx: &mut App) -> Result<(), String> {
        let Some(source) = source(cx) else {
            return Ok(());
        };
        match (self.mic(cx), self.owner) {
            (Mic::NeedsSetup | Mic::SettingUp, _) => self.shown = Shown::Setup,
            (Mic::Idle, _) => {
                self.cancel(cx);
                self.put_away();
                self.owner = Some(source.start(cx)?);
            }
            (Mic::Listening, Some(owner)) => source.stop(owner, cx),
            _ => {}
        }
        Ok(())
    }

    /// The end of the phrase this view started, once: its text, or why there is none, localised.
    /// The source keeps no copy.
    pub fn take(&mut self, cx: &mut App) -> Option<Result<String, String>> {
        let hearing = source(cx)?.hearing(self.owner?, cx);
        match hearing {
            Hearing::Listening | Hearing::Decoding => None,
            Hearing::Done(result) => {
                self.cancel(cx);
                Some(result)
            }
            Hearing::Dropped => {
                self.owner = None;
                None
            }
        }
    }

    /// The line about the speech model; `None` until a click on the button asks for it.
    pub fn line(&self, cx: &App) -> Option<Line> {
        match (&self.shown, source(cx)?.offer(cx)) {
            (Shown::Setup, Offer::NeedsSetup(setup)) => Some(setup.line()),
            (Shown::Ready { ended, .. }, Offer::Ready) if !ended.get() => Some(Line {
                text: t!("ui.phrase.ready"),
                widest: None,
                spoken: None,
                detail: None,
                is_failure: false,
                button: None,
            }),
            _ => None,
        }
    }

    /// Turns the line to "ready" when the model came while it showed, and ends that one after
    /// [`READY_FOR`], when it calls `redraw`. It never starts to listen.
    pub fn follow(&mut self, redraw: impl FnOnce(&mut App) + 'static, cx: &mut App) {
        let offer = source(cx).map_or(Offer::Absent, |source| source.offer(cx));
        self.shown = match (std::mem::take(&mut self.shown), offer) {
            (Shown::Setup, Offer::NeedsSetup(_)) => Shown::Setup,
            (Shown::Setup, Offer::Ready) => {
                Shown::ready(cx.background_executor().timer(READY_FOR), redraw, cx)
            }
            (ready @ Shown::Ready { .. }, Offer::Ready) => ready,
            _ => Shown::Nothing,
        };
    }

    /// The user goes on with something else, such as typing: the line goes, but not the progress
    /// of a download.
    pub fn go_on(&mut self, cx: &App) {
        if self.mic(cx) != Mic::SettingUp {
            self.put_away();
        }
    }

    /// Ends the line, whatever it says; a download goes on.
    pub fn put_away(&mut self) {
        self.shown = Shown::Nothing;
    }

    /// Drops this view's phrase; a result that comes later is not taken.
    pub fn cancel(&mut self, cx: &mut App) {
        if let Some(owner) = self.owner.take()
            && let Some(source) = source(cx)
        {
            source.cancel(owner, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{MouseUpEvent, TestAppContext};

    use super::*;
    use crate::testing::FakePhrases;

    fn text(text: &str) -> Hearing {
        Hearing::Done(Ok(text.into()))
    }

    #[gpui::test]
    fn without_a_source_or_with_it_off_there_is_no_button(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mut phrase = Phrase::default();
            assert_eq!(phrase.mic(cx), Mic::Absent);
            assert_eq!(phrase.click(cx), Ok(()));
            assert_eq!(phrase.take(cx), None);
            let fake = FakePhrases::install(cx);
            fake.offer.replace(Offer::Absent);
            assert_eq!(phrase.mic(cx), Mic::Absent);
            assert_eq!(phrase.click(cx), Ok(()));
            assert_eq!(fake.calls(), [] as [&str; 0]);
        });
    }

    const MB: u64 = 1 << 20;

    fn failed(cause: FailureCause, detail: &str) -> Setup {
        Setup::Failed(DownloadFailure {
            cause,
            detail: detail.into(),
        })
    }

    fn line(text: &str, button: Option<SetupButton>) -> Option<Line> {
        Some(Line {
            text: text.into(),
            widest: None,
            spoken: None,
            detail: None,
            is_failure: false,
            button,
        })
    }

    fn progress(shown: u8, spoken: u8) -> Option<Line> {
        let text = |percent: u8| format!("Downloading the speech model… {percent}%");
        let line = line(&text(shown), Some(SetupButton::Cancel))?;
        Some(Line {
            widest: Some(text(100)),
            spoken: Some(text(spoken)),
            ..line
        })
    }

    fn mouse(click_count: usize) -> ClickEvent {
        ClickEvent::Mouse(gpui::MouseClickEvent {
            up: MouseUpEvent {
                click_count,
                ..Default::default()
            },
            ..Default::default()
        })
    }

    #[test]
    fn the_setup_follows_the_model_and_counts_only_whole_percents() {
        let of = |state: &ModelState| Setup::of(state, 7);
        assert_eq!(of(&ModelState::Ready), None);
        assert_eq!(of(&ModelState::Missing), Some(Setup::Missing { bytes: 7 }));
        for (done, total, percent) in [
            (0, 0, 0),
            (5, 0, 0),
            (0, 1000, 0),
            (9, 1000, 0),
            (10, 1000, 1),
            (500, 1000, 50),
            (999, 1000, 99),
            (1000, 1000, 100),
            (1001, 1000, 100),
            (u64::MAX, u64::MAX, 100),
        ] {
            let state = ModelState::Downloading { done, total };
            let setup = Some(Setup::Downloading { percent });
            assert_eq!(of(&state), setup, "{done} of {total}");
        }
        let Setup::Failed(why) = failed(FailureCause::DiskFull, "os error 28") else {
            unreachable!()
        };
        let state = ModelState::Failed(why);
        let setup = failed(FailureCause::DiskFull, "os error 28");
        assert_eq!(of(&state), Some(setup));
    }

    #[gpui::test]
    fn a_click_without_the_model_shows_its_line_and_neither_downloads_nor_hears(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            let fake = FakePhrases::install(cx);
            let mut phrase = Phrase::default();
            let missing = "To speak, download the speech model (574 MB).";
            let failure = Line {
                text: "Download failed: the disk is full".into(),
                widest: None,
                spoken: None,
                detail: Some("os error 28".into()),
                is_failure: true,
                button: Some(SetupButton::Retry),
            };
            let not_there = "Speech model is not downloaded";
            let coming = "Downloading the speech model";
            for (setup, mic, label, expected) in [
                (
                    Setup::Missing { bytes: 574 * MB },
                    Mic::NeedsSetup,
                    not_there,
                    line(missing, Some(SetupButton::Download)),
                ),
                (
                    Setup::Downloading { percent: 0 },
                    Mic::SettingUp,
                    coming,
                    progress(0, 0),
                ),
                (
                    Setup::Downloading { percent: 1 },
                    Mic::SettingUp,
                    coming,
                    progress(1, 0),
                ),
                (
                    Setup::Downloading { percent: 99 },
                    Mic::SettingUp,
                    coming,
                    progress(99, 90),
                ),
                (
                    Setup::Downloading { percent: 100 },
                    Mic::SettingUp,
                    coming,
                    progress(100, 100),
                ),
                (
                    failed(FailureCause::DiskFull, "os error 28"),
                    Mic::NeedsSetup,
                    not_there,
                    Some(failure),
                ),
            ] {
                phrase.put_away();
                fake.offer.replace(Offer::NeedsSetup(setup.clone()));
                assert_eq!(phrase.mic(cx), mic, "{setup:?}");
                assert_eq!(mic.setup_label().as_deref(), Some(label), "{setup:?}");
                assert_eq!(phrase.line(cx), None, "{setup:?}: not asked for");
                assert_eq!(phrase.click(cx), Ok(()));
                assert_eq!(phrase.line(cx), expected, "{setup:?}");
                phrase.click(cx).unwrap();
                assert_eq!(phrase.line(cx), expected, "{setup:?}: it stays");
            }
            fake.offer
                .replace(Offer::NeedsSetup(failed(FailureCause::Network, " ")));
            assert_eq!(phrase.line(cx).unwrap().detail, None, "a blank detail");
            assert_eq!(fake.calls(), [] as [&str; 0]);
            for mic in [Mic::Absent, Mic::Idle, Mic::Listening, Mic::Decoding] {
                assert_eq!(mic.setup_label(), None, "{mic:?}");
            }
        });
    }

    #[test]
    fn a_screen_reader_is_told_whole_tens_and_the_whole_only_at_its_end() {
        for (shown, spoken) in [
            (0, 0),
            (1, 0),
            (9, 0),
            (10, 10),
            (11, 10),
            (19, 10),
            (20, 20),
            (55, 50),
            (89, 80),
            (90, 90),
            (99, 90),
            (100, 100),
        ] {
            assert_eq!(spoken_percent(shown), spoken, "{shown}");
        }
    }

    #[gpui::test]
    fn the_label_of_the_line_changes_once_in_ten_percent_and_with_each_state(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            let fake = FakePhrases::install(cx);
            fake.offer
                .replace(Offer::NeedsSetup(Setup::Missing { bytes: 574 * MB }));
            let mut phrase = Phrase::default();
            phrase.click(cx).unwrap();
            let label = |setup: Setup, cx: &App| {
                fake.offer.replace(Offer::NeedsSetup(setup));
                phrase.line(cx).unwrap().label().to_string()
            };
            let at = |percent: u8| format!("Downloading the speech model… {percent}%");

            let mut said: Vec<String> = Vec::new();
            for percent in 0..=100 {
                said.push(label(Setup::Downloading { percent }, cx));
            }
            said.dedup();
            assert_eq!(said, [0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100].map(at));

            for (percent, spoken) in [(45, 40), (41, 40), (38, 30), (0, 0)] {
                let back = label(Setup::Downloading { percent }, cx);
                assert_eq!(back, at(spoken), "back at {percent}");
            }

            assert_eq!(label(Setup::Downloading { percent: 57 }, cx), at(50));
            assert_eq!(
                label(failed(FailureCause::DiskFull, "os error 28"), cx),
                "Download failed: the disk is full"
            );
            assert_eq!(
                label(Setup::Missing { bytes: 574 * MB }, cx),
                "To speak, download the speech model (574 MB)."
            );
            assert_eq!(label(Setup::Downloading { percent: 58 }, cx), at(50));
        });
    }

    #[gpui::test]
    fn a_button_does_what_it_says_once_for_a_double_click(cx: &mut TestAppContext) {
        cx.update(|cx| {
            SetupButton::Download.click(&mouse(1), cx);
            let fake = FakePhrases::install(cx);
            for (button, label, call) in [
                (SetupButton::Download, "Download", "set up"),
                (SetupButton::Cancel, "Cancel", "cancel set up"),
                (SetupButton::Retry, "Try again", "set up"),
            ] {
                assert_eq!(button.label(), label);
                // macOS counts 0 for the release of a long press.
                for click_count in [0, 1] {
                    button.click(&mouse(click_count), cx);
                    assert_eq!(fake.calls(), [call], "{button:?}");
                }
                button.click(&mouse(2), cx);
                button.click(&mouse(3), cx);
                assert_eq!(fake.calls(), [] as [&str; 0], "{button:?}");
                button.click(&ClickEvent::Keyboard(Default::default()), cx);
                assert_eq!(fake.calls(), [call], "{button:?}: a key");
            }
        });
    }

    #[gpui::test]
    fn the_model_that_comes_is_told_for_a_while_only_where_the_line_showed(
        cx: &mut TestAppContext,
    ) {
        let ready = || line("The speech model is ready.", None);
        let redrawn = Rc::new(Cell::new(0));
        let follow = |phrase: &mut Phrase, cx: &mut App| {
            let redrawn = redrawn.clone();
            phrase.follow(move |_| redrawn.set(redrawn.get() + 1), cx);
        };
        let (mut asked, mut other) = (Phrase::default(), Phrase::default());
        let fake = cx.update(|cx| {
            let fake = FakePhrases::install(cx);
            let coming = Setup::Downloading { percent: 100 };
            fake.offer.replace(Offer::NeedsSetup(coming));
            asked.click(cx).unwrap();
            follow(&mut asked, cx);
            fake.offer.replace(Offer::Ready);
            for phrase in [&mut asked, &mut other] {
                follow(phrase, cx);
                follow(phrase, cx);
                assert_eq!(phrase.mic(cx), Mic::Idle);
            }
            assert_eq!((asked.line(cx), other.line(cx)), (ready(), None));
            fake
        });
        cx.executor()
            .advance_clock(READY_FOR - Duration::from_millis(1));
        cx.update(|cx| {
            follow(&mut asked, cx);
            assert_eq!((asked.line(cx), redrawn.get()), (ready(), 0));
        });
        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!((asked.line(cx), redrawn.get()), (None, 1));
            follow(&mut asked, cx);
            assert_eq!(asked.line(cx), None);
            assert_eq!(fake.calls(), [] as [&str; 0], "it never listens by itself");
        });
    }

    #[gpui::test]
    fn the_ready_line_goes_with_its_timer_also_when_that_ends_early(cx: &mut TestAppContext) {
        let redrawn = Rc::new(Cell::new(false));
        let early = Duration::from_millis(1);
        let mut phrase = Phrase::default();
        let start = cx.update(|cx| {
            FakePhrases::install(cx);
            let timer = cx.background_executor().timer(READY_FOR - early);
            let is_redrawn = redrawn.clone();
            phrase.shown = Shown::ready(timer, move |_| is_redrawn.set(true), cx);
            cx.background_executor().now()
        });
        cx.executor().advance_clock(READY_FOR - 2 * early);
        cx.run_until_parked();
        cx.update(|cx| {
            phrase.follow(|_| (), cx);
            assert!(phrase.line(cx).is_some() && !redrawn.get());
        });
        cx.executor().advance_clock(early);
        cx.run_until_parked();
        cx.update(|cx| {
            let now = cx.background_executor().now();
            assert!(now < start + READY_FOR, "by the clock it is not over");
            assert_eq!((phrase.line(cx), redrawn.get()), (None, true));
            phrase.follow(|_| (), cx);
            assert_eq!(phrase.line(cx), None);
        });
    }

    #[gpui::test]
    fn the_ready_line_ends_with_a_start_a_step_and_a_model_that_went(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let fake = FakePhrases::install(cx);
            let missing = || Offer::NeedsSetup(Setup::Missing { bytes: MB });
            let ready = |phrase: &mut Phrase, cx: &mut App| {
                fake.offer.replace(missing());
                phrase.click(cx).unwrap();
                fake.offer.replace(Offer::Ready);
                phrase.follow(|_| (), cx);
                assert!(phrase.line(cx).is_some());
            };
            let mut phrase = Phrase::default();
            ready(&mut phrase, cx);
            phrase.click(cx).unwrap();
            assert_eq!((phrase.mic(cx), phrase.line(cx)), (Mic::Listening, None));
            phrase.cancel(cx);
            ready(&mut phrase, cx);
            phrase.go_on(cx);
            assert_eq!(phrase.line(cx), None);
            for gone in [missing(), Offer::Absent] {
                ready(&mut phrase, cx);
                fake.offer.replace(gone);
                assert_eq!(phrase.line(cx), None);
                phrase.follow(|_| (), cx);
                fake.offer.replace(Offer::Ready);
                assert_eq!(phrase.line(cx), None, "it does not come back");
            }
        });
    }

    #[gpui::test]
    fn typing_leaves_only_the_progress_and_closing_leaves_nothing(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let fake = FakePhrases::install(cx);
            let mut phrase = Phrase::default();
            for (setup, stays) in [
                (Setup::Missing { bytes: 1 }, false),
                (Setup::Downloading { percent: 40 }, true),
                (failed(FailureCause::Network, "offline"), false),
            ] {
                fake.offer.replace(Offer::NeedsSetup(setup.clone()));
                phrase.click(cx).unwrap();
                phrase.go_on(cx);
                assert_eq!(phrase.line(cx).is_some(), stays, "{setup:?}");
                phrase.click(cx).unwrap();
                phrase.put_away();
                assert_eq!(phrase.line(cx), None, "{setup:?}");
            }
            assert_eq!(fake.calls(), [] as [&str; 0], "a download goes on");
        });
    }

    #[test]
    fn every_language_has_the_words_and_their_numbers() {
        for language in crate::i18n::LANGUAGES {
            let code = language.code;
            let text = |key: &str| {
                let key = format!("ui.phrase.{key}");
                let args: [(&str, &dyn std::fmt::Display); 2] =
                    [("size", &"574 MB"), ("percent", &"41%")];
                let text = crate::i18n::text_in(code, &key, &args);
                let english = crate::i18n::text_in("en", &key, &args);
                assert_ne!(text, key, "{code}");
                assert!(code == "en" || text != english, "{key} in {code}");
                text
            };
            text("missing_label");
            text("downloading_label");
            text("ready");
            assert!(text("missing").contains("574 MB"), "{code}");
            assert!(text("downloading").contains("41%"), "{code}");
        }
    }

    #[gpui::test]
    fn only_the_view_that_started_gets_the_text_and_once(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let fake = FakePhrases::install(cx);
            let (mut a, mut b) = (Phrase::default(), Phrase::default());
            a.click(cx).unwrap();
            assert_eq!((a.mic(cx), b.mic(cx)), (Mic::Listening, Mic::Idle));
            assert_eq!(a.take(cx), None, "not ended");
            fake.now(Hearing::Decoding);
            assert_eq!((a.mic(cx), b.mic(cx)), (Mic::Decoding, Mic::Idle));
            a.click(cx).unwrap();
            fake.now(text("notes"));
            assert_eq!(b.take(cx), None);
            assert_eq!(a.take(cx), Some(Ok("notes".into())));
            assert_eq!(a.take(cx), None);
            assert_eq!(a.mic(cx), Mic::Idle);
            assert!(fake.slot.borrow().is_none(), "the source keeps no text");
            assert_eq!(fake.calls(), ["start 1", "cancel 1"]);
        });
    }

    #[gpui::test]
    fn the_starter_of_a_replaced_phrase_gets_nothing(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let fake = FakePhrases::install(cx);
            let (mut a, mut b) = (Phrase::default(), Phrase::default());
            a.click(cx).unwrap();
            fake.now(text("old"));
            b.click(cx).unwrap();
            fake.now(text("new"));
            assert_eq!(a.take(cx), None);
            a.cancel(cx);
            assert_eq!(b.take(cx), Some(Ok("new".into())), "a's end leaves it");
        });
    }

    #[gpui::test]
    fn a_second_click_stops_early_and_the_text_comes_once(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let fake = FakePhrases::install(cx);
            let mut phrase = Phrase::default();
            phrase.click(cx).unwrap();
            phrase.click(cx).unwrap();
            assert_eq!(fake.calls(), ["start 1", "stop 1"]);
            fake.now(text("mail"));
            assert_eq!(phrase.take(cx), Some(Ok("mail".into())));
            assert_eq!(phrase.take(cx), None);
        });
    }

    #[gpui::test]
    fn after_a_cancel_no_result_is_taken(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let fake = FakePhrases::install(cx);
            let mut phrase = Phrase::default();
            phrase.click(cx).unwrap();
            phrase.cancel(cx);
            *fake.slot.borrow_mut() = Some((1, text("late")));
            assert_eq!(phrase.take(cx), None);
            assert_eq!(phrase.mic(cx), Mic::Idle);
            phrase.cancel(cx);
            assert_eq!(fake.calls(), ["start 1", "cancel 1"], "twice is nothing");
        });
    }

    #[gpui::test]
    fn a_refusal_and_a_failure_say_why_and_the_next_click_starts_again(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let fake = FakePhrases::install(cx);
            let mut phrase = Phrase::default();
            fake.refuse.set(true);
            assert_eq!(phrase.click(cx), Err("blocked".into()));
            assert_eq!((phrase.mic(cx), phrase.take(cx)), (Mic::Idle, None));
            fake.refuse.set(false);
            phrase.click(cx).unwrap();
            fake.now(Hearing::Done(Err("nothing heard".into())));
            assert_eq!(phrase.take(cx), Some(Err("nothing heard".into())));
            phrase.click(cx).unwrap();
            assert_eq!(phrase.mic(cx), Mic::Listening);
        });
    }
}
