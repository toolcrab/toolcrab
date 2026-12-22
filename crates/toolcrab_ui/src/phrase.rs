//! Hears one short spoken phrase for a field of any feature: the feature that can hear installs
//! `Phrases`, a view keeps a `Phrase` beside its field and gets only what its own click heard.

use std::rc::Rc;

use gpui::{App, Global, Subscription};

/// Whether phrases can be heard now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    /// The feature that hears is off.
    Absent,
    /// Something is missing first (the speech model); `PhraseSource::set_up` shows it.
    NeedsSetup,
    Ready,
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

/// Hears phrases, one at a time in the whole app. Views use it through `Phrase`.
pub trait PhraseSource {
    fn offer(&self, cx: &App) -> Offer;
    /// Shows the user what is missing.
    fn set_up(&self, cx: &mut App);
    /// Starts to listen for a new owner; the error says why not, localised. A start refused
    /// later (another phrase or a dictation runs) comes as the owner's `Hearing::Done`.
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
    /// A click opens the setup.
    NeedsSetup,
    /// A click starts to listen.
    Idle,
    /// A click stops the listening.
    Listening,
    Decoding,
}

/// One view's way to hear a phrase. Call `take` on each `PhraseSource::observe` change, and
/// `cancel` when the view closes (`Context::on_release`): dropping it does not end the listening.
#[derive(Default)]
pub struct Phrase {
    /// The start whose result is still awaited.
    owner: Option<u64>,
}

impl Phrase {
    /// The button now; another view's phrase does not show here.
    pub fn mic(&self, cx: &App) -> Mic {
        let Some(source) = source(cx) else {
            return Mic::Absent;
        };
        match source.offer(cx) {
            Offer::Absent => Mic::Absent,
            Offer::NeedsSetup => Mic::NeedsSetup,
            Offer::Ready => match self.owner.map(|owner| source.hearing(owner, cx)) {
                Some(Hearing::Listening) => Mic::Listening,
                Some(Hearing::Decoding) => Mic::Decoding,
                Some(Hearing::Done(_) | Hearing::Dropped) | None => Mic::Idle,
            },
        }
    }

    /// The button's click, as `Mic` says; the error is why it cannot listen, localised.
    pub fn click(&mut self, cx: &mut App) -> Result<(), String> {
        let Some(source) = source(cx) else {
            return Ok(());
        };
        match (self.mic(cx), self.owner) {
            (Mic::NeedsSetup, _) => source.set_up(cx),
            (Mic::Idle, _) => {
                self.cancel(cx);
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
    use std::cell::{Cell, RefCell};

    use gpui::TestAppContext;

    use super::*;

    /// One slot, as the real source has.
    struct Fake {
        offer: Cell<Offer>,
        refuse: Cell<bool>,
        next: Cell<u64>,
        slot: RefCell<Option<(u64, Hearing)>>,
        calls: RefCell<Vec<String>>,
    }

    impl Fake {
        fn install(cx: &mut App) -> Rc<Self> {
            let fake = Rc::new(Self {
                offer: Cell::new(Offer::Ready),
                refuse: Cell::new(false),
                next: Cell::new(0),
                slot: RefCell::new(None),
                calls: RefCell::default(),
            });
            cx.set_global(Phrases(fake.clone()));
            fake
        }

        fn now(&self, hearing: Hearing) {
            self.slot.borrow_mut().as_mut().unwrap().1 = hearing;
        }

        fn calls(&self) -> Vec<String> {
            self.calls.take()
        }
    }

    impl PhraseSource for Fake {
        fn offer(&self, _: &App) -> Offer {
            self.offer.get()
        }

        fn set_up(&self, _: &mut App) {
            self.calls.borrow_mut().push("set up".into());
        }

        fn start(&self, _: &mut App) -> Result<u64, String> {
            if self.refuse.get() {
                return Err("blocked".into());
            }
            self.next.set(self.next.get() + 1);
            let owner = self.next.get();
            *self.slot.borrow_mut() = Some((owner, Hearing::Listening));
            self.calls.borrow_mut().push(format!("start {owner}"));
            Ok(owner)
        }

        fn hearing(&self, owner: u64, _: &App) -> Hearing {
            match &*self.slot.borrow() {
                Some((of, hearing)) if *of == owner => hearing.clone(),
                _ => Hearing::Dropped,
            }
        }

        fn stop(&self, owner: u64, _: &mut App) {
            self.calls.borrow_mut().push(format!("stop {owner}"));
        }

        fn cancel(&self, owner: u64, _: &mut App) {
            self.calls.borrow_mut().push(format!("cancel {owner}"));
            self.slot.borrow_mut().take_if(|(of, _)| *of == owner);
        }

        fn observe(&self, _: Rc<dyn Fn(&mut App)>, _: &mut App) -> Option<Subscription> {
            None
        }
    }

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
            let fake = Fake::install(cx);
            fake.offer.set(Offer::Absent);
            assert_eq!(phrase.mic(cx), Mic::Absent);
            assert_eq!(phrase.click(cx), Ok(()));
            assert_eq!(fake.calls(), [] as [&str; 0]);
        });
    }

    #[gpui::test]
    fn a_click_that_needs_setup_opens_it_and_hears_nothing(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let fake = Fake::install(cx);
            fake.offer.set(Offer::NeedsSetup);
            let mut phrase = Phrase::default();
            assert_eq!(phrase.mic(cx), Mic::NeedsSetup);
            assert_eq!(phrase.click(cx), Ok(()));
            assert_eq!(fake.calls(), ["set up"]);
        });
    }

    #[gpui::test]
    fn only_the_view_that_started_gets_the_text_and_once(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let fake = Fake::install(cx);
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
            let fake = Fake::install(cx);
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
            let fake = Fake::install(cx);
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
            let fake = Fake::install(cx);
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
            let fake = Fake::install(cx);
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
