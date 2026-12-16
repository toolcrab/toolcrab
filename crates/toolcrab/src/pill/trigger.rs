//! Which finished selections get a pill: the worker thread's loop over the hub's gestures, the
//! rules of a read, the calm after a gesture and the main thread's last check. Every "no pill"
//! after the read forgets what the hub keeps of an app's pressed Copy for that gesture. The
//! selected text is never logged.

use std::fmt;
use std::time::{Duration, Instant};

use anyhow::Result;
use toolcrab_clipboard::service::select_copy::offered_editability;
use toolcrab_core::selection::{
    CopiedState, Inbox, NoPress, Stopped, gesture_may_press, is_own_app, too_short,
};
use toolcrab_platform::{
    AppId, CopyOffer, Editability, GestureKind, Pid, ScreenRect, Selected, SelectionEnd, TextBlock,
};
use toolcrab_ui::feature::Origin;

use super::Denied;

/// How long after a gesture's end the pill waits before it shows, so a quick newer gesture
/// (a double click that becomes a triple click) shows one pill; a plain drag of read text does
/// not wait (`calm_for`).
pub const CALM: Duration = Duration::from_millis(300);

/// What the pill offers for: the read's text, or the app's own Copy. No `Debug` of the text.
#[derive(Clone, PartialEq)]
pub enum PillSource {
    /// The selected text and its blocks, as the read gave them.
    Text {
        text: String,
        blocks: Vec<TextBlock>,
    },
    /// No text could be read; the app offers its own Copy.
    CanCopy(CopyOffer),
}

impl PillSource {
    /// The kind and length for the log.
    pub fn describe(&self) -> String {
        match self {
            Self::Text { text, blocks } => format!(
                "text of {} chars in {} blocks",
                text.chars().count(),
                blocks.len()
            ),
            Self::CanCopy(_) => "the app's Copy".into(),
        }
    }
}

impl fmt::Debug for PillSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.describe())
    }
}

/// A gesture the worker found worth a pill, for the main thread's last check.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    /// The gesture count its end came at.
    pub gestures: u64,
    pub source: PillSource,
    /// Where it was selected: `pid` the app in front at the read, `editability` as the read or
    /// the offered Copy's focus tells.
    pub origin: Origin,
    /// When the worker got the gesture's end, before its read.
    pub came: Instant,
}

/// Why a gesture gets no pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoPill {
    /// The read failed: the permission it needs is missing.
    Unreadable,
    /// The gesture was a window drag or a title bar press.
    Gesture(NoPress),
    /// The system told no place for the end.
    NoPointer,
    /// Selected in Toolcrab itself.
    OwnApp,
    Nothing,
    /// Fewer than `MIN_CHARS` characters.
    TooShort,
    /// A newer gesture came before the pill showed.
    Newer,
    /// The app's Copy, pressed for this gesture, gave no text.
    CopiedNothing,
    /// The pill's window is switched off.
    Off,
    /// Another app came to the front meanwhile.
    AppLeft,
    /// A key went down after the gesture's end.
    KeyPressed,
    /// No display holds the place.
    NoDisplay,
}

impl NoPill {
    /// The rule in the log's words.
    pub fn name(self) -> &'static str {
        match self {
            Self::Unreadable => "the selection cannot be read",
            Self::Gesture(NoPress::WindowMoved) => "a window moved",
            Self::Gesture(NoPress::TitleBar) => "a title bar press",
            Self::Gesture(NoPress::Again) => "the same gesture again",
            Self::NoPointer => "no place told",
            Self::OwnApp => "selected in Toolcrab",
            Self::Nothing => "nothing selected",
            Self::TooShort => "too short",
            Self::Newer => "a newer gesture came",
            Self::CopiedNothing => "the app's Copy gave no text",
            Self::Off => "switched off",
            Self::AppLeft => "another app is in front",
            Self::KeyPressed => "a key went down",
            Self::NoDisplay => "no display there",
        }
    }
}

/// What a read gives the pill.
#[derive(Debug)]
pub struct Found {
    pub source: PillSource,
    /// The app in front.
    pub pid: Option<Pid>,
    /// The app it was selected in and where (`Candidate`).
    pub app: Option<AppId>,
    pub editability: Editability,
    /// Where the gesture ended.
    pub pointer: (f64, f64),
}

/// The selection's rect for a gesture that ended at the point given.
pub type Bounds = Box<dyn Fn(Option<(f64, f64)>) -> Option<ScreenRect> + Send>;

/// What one gesture came to on the worker.
#[derive(Debug, PartialEq)]
pub enum Considered {
    Show(Candidate),
    /// No pill; the hub forgot the gesture's copied text.
    Skip(NoPill),
    /// A newer end, with its gesture count, cut the calm short; no pill for this one.
    Newer((SelectionEnd, u64)),
    /// The listener stopped.
    Stopped,
}

/// The rules of a read of `end`, with the app `front` in front just after it; what a pill
/// shows and where its gesture ended. Not `Gesture(Again)`: every gesture is new to the pill.
pub fn judge(
    end: SelectionEnd,
    read: Result<Option<Selected>>,
    front: Option<Pid>,
) -> Result<Found, NoPill> {
    let selected = read.map_err(|_| NoPill::Unreadable)?;
    if let Some(why) = gesture_may_press(end.window, false) {
        return Err(NoPill::Gesture(why));
    }
    let pointer = end.at.ok_or(NoPill::NoPointer)?;
    let (source, app, pid, editability) = match selected.ok_or(NoPill::Nothing)? {
        Selected::Text(read) => (
            PillSource::Text {
                text: read.text,
                blocks: read.blocks,
            },
            read.app,
            front,
            read.editability,
        ),
        Selected::CanCopy(offer) => {
            let (app, pid) = (offer.app.clone(), Some(offer.pid));
            let editability = offered_editability(offer.focus);
            (PillSource::CanCopy(offer), app, pid, editability)
        }
    };
    if app.as_ref().is_some_and(is_own_app) {
        return Err(NoPill::OwnApp);
    }
    if matches!(&source, PillSource::Text { text, .. } if too_short(text)) {
        return Err(NoPill::TooShort);
    }
    Ok(Found {
        source,
        pid,
        app,
        editability,
        pointer,
    })
}

/// How long the pill waits after an end of `kind` whose read gave `source`: nothing for a
/// plain drag of read text, which no newer click continues and for which nobody pressed the
/// app's Copy; else `calm`.
pub fn calm_for(kind: GestureKind, source: &PillSource, calm: Duration) -> Duration {
    match (kind, source) {
        (GestureKind::Drag, PillSource::Text { .. }) => Duration::ZERO,
        _ => calm,
    }
}

/// What the hub keeps of a press of the app's Copy for the gesture, once the calm is over.
pub fn after_calm(copied: CopiedState) -> Result<(), NoPill> {
    match copied {
        CopiedState::NoText => Err(NoPill::CopiedNothing),
        CopiedState::Empty | CopiedState::Awaited | CopiedState::Text => Ok(()),
    }
}

/// The main thread's check just before showing `candidate`: the hub counts `gestures` and
/// `front` is in front now.
pub fn recheck(candidate: &Candidate, gestures: u64, front: Option<Pid>) -> Result<(), NoPill> {
    if gestures != candidate.gestures {
        Err(NoPill::Newer)
    } else if front != candidate.origin.pid {
        Err(NoPill::AppLeft)
    } else {
        Ok(())
    }
}

/// The main thread's check of `candidate` against the time the last key went down, `key`: a
/// key after the gesture's end may have changed the selection.
pub fn no_key_since(candidate: &Candidate, key: Option<Instant>) -> Result<(), NoPill> {
    match key {
        Some(at) if at > candidate.came => Err(NoPill::KeyPressed),
        _ => Ok(()),
    }
}

/// No pill for the gesture counted `gestures`, for `why`: the hub forgets what it keeps of an
/// app's pressed Copy for it.
pub fn decline(inbox: &Inbox, gestures: u64, why: NoPill) {
    inbox.forget_copied(gestures);
    log::debug!("pill: gesture {gestures} gets none, {}", why.name());
}

/// How the worker reads and waits; the system's in the app, fakes in tests.
pub struct Trigger {
    /// `selection_bounds` in the app.
    pub bounds: Bounds,
    pub calm: Duration,
    /// Whether the last read failed for want of the permission; one warning per run of fails.
    pub denied: Denied,
}

impl Trigger {
    /// One gesture's way from its end, which came at `came` with the hub counting `gestures`:
    /// the read at once (joining another listener's read of it), its rules, the rect and the
    /// rest of the calm, then what the hub keeps of a pressed Copy.
    pub fn consider(
        &self,
        inbox: &Inbox,
        end: SelectionEnd,
        gestures: u64,
        came: Instant,
    ) -> Considered {
        let read = inbox.read(end);
        let front = inbox.source().front();
        self.note_read(gestures, &read, inbox.reads());
        let skip = |why| {
            decline(inbox, gestures, why);
            Considered::Skip(why)
        };
        let found = match judge(end, read, front) {
            Ok(found) => found,
            Err(why) => return skip(why),
        };
        let rect = (self.bounds)(Some(found.pointer));
        let calm = calm_for(end.kind, &found.source, self.calm);
        match inbox.next(Some(came + calm)) {
            Ok(Some(newer)) => {
                decline(inbox, gestures, NoPill::Newer);
                return Considered::Newer(newer);
            }
            Ok(None) => {}
            Err(Stopped) => return Considered::Stopped,
        }
        if inbox.gestures() != gestures {
            return skip(NoPill::Newer);
        }
        if let Err(why) = after_calm(inbox.copied()) {
            return skip(why);
        }
        Considered::Show(Candidate {
            gestures,
            source: found.source,
            origin: Origin {
                pid: found.pid,
                app: found.app,
                editability: found.editability,
                rect,
                pointer: found.pointer,
            },
            came,
        })
    }

    /// Logs the read's kind and length, and warns once when reads start failing.
    pub fn note_read(&self, gestures: u64, read: &Result<Option<Selected>>, reads: u64) {
        let kind = match read {
            Ok(None) => "nothing".to_string(),
            Ok(Some(Selected::Text(read))) => {
                format!("text of {} chars", read.text.chars().count())
            }
            Ok(Some(Selected::CanCopy(_))) => "the app's Copy offered".to_string(),
            Err(error) => {
                if !self.denied.set(true) {
                    log::warn!("the pill cannot read the selection: {error:#}");
                }
                "a failed read".to_string()
            }
        };
        if read.is_ok() {
            self.denied.set(false);
        }
        log::debug!("pill: gesture {gestures} read {kind}, {reads} source reads this gesture");
    }

    /// The worker's loop: each end `inbox` gives is considered and each candidate handed to
    /// `found`; `counted` is told of each end as it comes. Ends once the listener stopped.
    pub fn run(&self, inbox: &Inbox, counted: impl Fn(), found: impl Fn(Candidate)) {
        let mut next = None;
        loop {
            let (end, gestures) = match next.take() {
                Some(taken) => taken,
                None => match inbox.next(None) {
                    Ok(Some(taken)) => taken,
                    Ok(None) => continue,
                    Err(Stopped) => return,
                },
            };
            let came = Instant::now();
            counted();
            match self.consider(inbox, end, gestures, came) {
                Considered::Show(candidate) => found(candidate),
                Considered::Skip(_) => {}
                Considered::Newer(newer) => next = Some(newer),
                Considered::Stopped => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use toolcrab_core::selection::{Listener, MIN_CHARS, PressEngine, SelectionHub};
    use toolcrab_platform::{AppId, FakeSelection, PressWindow, SelectionRead};

    use super::*;
    use crate::pill::test_support::{APP, AT, Board, end, offer, press, read_of};

    fn own() -> AppId {
        AppId::bundle("org.toolcrab.Toolcrab")
    }

    #[test]
    fn a_read_text_or_an_offered_copy_gets_a_pill_in_any_app_and_field() {
        let text = Selected::Text(SelectionRead {
            blocks: vec![TextBlock {
                end: 5,
                kind: toolcrab_platform::BlockKind::Heading,
                marker: 0,
            }],
            ..read_of("hello", Some(AppId::bundle("com.google.Chrome")))
        });
        let Found {
            source,
            pid,
            app,
            editability,
            pointer,
        } = judge(end(), Ok(Some(text)), Some(APP)).unwrap();
        assert_eq!(
            app,
            Some(AppId::bundle("com.google.Chrome")),
            "the read's app"
        );
        assert_eq!(editability, Editability::Editable, "the read's");
        assert_eq!(
            source,
            PillSource::Text {
                text: "hello".into(),
                blocks: vec![TextBlock {
                    end: 5,
                    kind: toolcrab_platform::BlockKind::Heading,
                    marker: 0,
                }],
            },
            "as the read gave it"
        );
        assert_eq!((pid, pointer), (Some(APP), AT));
        let offered = Selected::CanCopy(offer(None));
        let Found {
            source,
            pid,
            editability,
            ..
        } = judge(end(), Ok(Some(offered)), Some(APP)).unwrap();
        assert_eq!(
            editability,
            Editability::Unknown,
            "a focused field may hold it"
        );
        assert_eq!(source, PillSource::CanCopy(offer(None)));
        assert_eq!(pid, Some(Pid(7)), "the offer's app");
        let unknown = SelectionEnd {
            window: PressWindow::Unknown,
            ..end()
        };
        let read = Ok(Some(Selected::Text(read_of("hi", None))));
        assert!(
            judge(unknown, read, None).is_ok(),
            "an unknown window, an unknown app"
        );
    }

    #[test]
    fn each_rule_of_a_read_gives_its_reason() {
        let text = |text: &str| Ok(Some(Selected::Text(read_of(text, None))));
        let moved = SelectionEnd {
            window: PressWindow::Moved,
            ..end()
        };
        let title = SelectionEnd {
            window: PressWindow::TitleBar,
            ..end()
        };
        let untold = SelectionEnd { at: None, ..end() };
        let short = "a".repeat(MIN_CHARS - 1);
        let cases: Vec<(SelectionEnd, Result<Option<Selected>>, NoPill)> = vec![
            (end(), Err(anyhow::anyhow!("denied")), NoPill::Unreadable),
            (moved, text("hello"), NoPill::Gesture(NoPress::WindowMoved)),
            (title, text("hello"), NoPill::Gesture(NoPress::TitleBar)),
            (untold, text("hello"), NoPill::NoPointer),
            (end(), Ok(None), NoPill::Nothing),
            (end(), text(&short), NoPill::TooShort),
            (end(), text(&format!("  {short}\n ")), NoPill::TooShort),
            (
                end(),
                Ok(Some(Selected::Text(read_of("hello", Some(own()))))),
                NoPill::OwnApp,
            ),
            (
                end(),
                Ok(Some(Selected::CanCopy(offer(Some(own()))))),
                NoPill::OwnApp,
            ),
        ];
        for (end, read, want) in cases {
            assert_eq!(
                judge(end, read, Some(APP)).map(|_| ()),
                Err(want),
                "{want:?}"
            );
        }
        let offered = judge(end(), Ok(Some(Selected::CanCopy(offer(None)))), None);
        assert!(offered.is_ok(), "an offered Copy has no length rule");
    }

    #[test]
    fn a_copy_that_gave_nothing_is_the_only_copied_state_without_a_pill() {
        use CopiedState::*;
        let got: Vec<_> = [Empty, Awaited, Text, NoText].map(after_calm).to_vec();
        assert_eq!(got, [Ok(()), Ok(()), Ok(()), Err(NoPill::CopiedNothing)]);
    }

    fn candidate() -> Candidate {
        Candidate {
            gestures: 5,
            source: PillSource::CanCopy(offer(None)),
            origin: Origin {
                pid: Some(APP),
                app: None,
                editability: Editability::Unknown,
                rect: None,
                pointer: AT,
            },
            came: Instant::now(),
        }
    }

    #[test]
    fn the_main_thread_shows_only_for_the_last_gesture_in_the_same_app() {
        let candidate = candidate();
        assert_eq!(recheck(&candidate, 5, Some(APP)), Ok(()));
        assert_eq!(recheck(&candidate, 6, Some(APP)), Err(NoPill::Newer));
        assert_eq!(recheck(&candidate, 5, Some(Pid(8))), Err(NoPill::AppLeft));
        assert_eq!(recheck(&candidate, 5, None), Err(NoPill::AppLeft));
    }

    #[test]
    fn a_key_after_the_gesture_s_end_turns_it_down_and_one_before_does_not() {
        let candidate = candidate();
        let came = candidate.came;
        assert_eq!(no_key_since(&candidate, None), Ok(()), "no key yet");
        let before = came - Duration::from_millis(1);
        assert_eq!(no_key_since(&candidate, Some(before)), Ok(()));
        assert_eq!(no_key_since(&candidate, Some(came)), Ok(()), "not after");
        let after = came + Duration::from_millis(1);
        assert_eq!(
            no_key_since(&candidate, Some(after)),
            Err(NoPill::KeyPressed)
        );
    }

    #[test]
    fn neither_the_source_nor_a_candidate_shows_its_text_in_debug() {
        let mut candidate = candidate();
        candidate.source = PillSource::Text {
            text: "secret words".into(),
            blocks: Vec::new(),
        };
        let shown = format!("{candidate:?}");
        assert!(!shown.contains("secret"), "{shown}");
        assert!(shown.contains("12 chars"), "{shown}");
    }

    /// A hub over a fake selection, a listener on it that watches and fetches, and its inbox.
    struct Rig {
        selection: FakeSelection,
        _listener: Listener,
        inbox: Inbox,
        engine: PressEngine,
        board: Board,
    }

    fn rig() -> Rig {
        let selection = FakeSelection::default();
        let hub = SelectionHub::new({
            let selection = selection.clone();
            move || Ok(Box::new(selection.clone()))
        });
        let mut listener = hub.listen(|| {}).unwrap();
        listener.set_fetching(true);
        listener.set_watching(true).unwrap();
        let inbox = listener.inbox();
        selection.bring_to_front(Some(APP));
        Rig {
            selection,
            _listener: listener,
            inbox,
            engine: PressEngine::default(),
            board: Board::default(),
        }
    }

    impl Rig {
        /// Ends a gesture and takes its end, with the count it got.
        fn gesture(&self, end: SelectionEnd) -> (SelectionEnd, u64) {
            assert!(self.selection.end(end));
            self.inbox.next(Some(Instant::now())).unwrap().unwrap()
        }

        /// Presses the app's Copy for the current gesture (`test_support::press`).
        fn press(&self) -> toolcrab_core::selection::Press {
            press(&self.engine, &self.board, &self.selection, &self.inbox)
        }
    }

    fn trigger(
        bounds: impl Fn(Option<(f64, f64)>) -> Option<ScreenRect> + Send + 'static,
    ) -> Trigger {
        Trigger {
            bounds: Box::new(bounds),
            calm: Duration::ZERO,
            denied: Denied::default(),
        }
    }

    const RECT: ScreenRect = ScreenRect {
        x: 280.0,
        y: 380.0,
        width: 90.0,
        height: 18.0,
    };

    #[test]
    fn a_read_text_comes_with_its_rect_its_app_and_the_end() {
        let rig = rig();
        rig.selection.select(Some(read_of("hello", None)));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let trigger = trigger({
            let asked = asked.clone();
            move |at| {
                asked.lock().unwrap().push(at);
                Some(RECT)
            }
        });
        let (end, gestures) = rig.gesture(end());
        let came = Instant::now();
        let considered = trigger.consider(&rig.inbox, end, gestures, came);
        assert_eq!(
            considered,
            Considered::Show(Candidate {
                gestures,
                source: PillSource::Text {
                    text: "hello".into(),
                    blocks: Vec::new()
                },
                origin: Origin {
                    pid: Some(APP),
                    app: None,
                    editability: Editability::Editable,
                    rect: Some(RECT),
                    pointer: AT,
                },
                came,
            })
        );
        assert_eq!(*asked.lock().unwrap(), [Some(AT)], "the rect at the end");
        assert_eq!(rig.selection.reads(), [end], "read once");
    }

    #[test]
    fn a_gesture_without_a_pill_asks_no_rect_and_forgets_the_copied_text() {
        let rig = rig();
        let asked = Arc::new(AtomicBool::new(false));
        let trigger = trigger({
            let asked = asked.clone();
            move |_| {
                asked.store(true, Ordering::SeqCst);
                None
            }
        });
        let moved = SelectionEnd {
            window: PressWindow::Moved,
            ..end()
        };
        for (end, selected, why) in [
            (end(), None, NoPill::Nothing),
            (end(), Some(read_of("a", None)), NoPill::TooShort),
            (end(), Some(read_of("hello", Some(own()))), NoPill::OwnApp),
            (
                moved,
                Some(read_of("hello", None)),
                NoPill::Gesture(NoPress::WindowMoved),
            ),
        ] {
            let (end, gestures) = rig.gesture(end);
            let press = rig.press();
            assert_eq!(rig.inbox.copied(), CopiedState::Awaited, "{why:?}");
            rig.selection.select(selected);
            let considered = trigger.consider(&rig.inbox, end, gestures, Instant::now());
            assert_eq!(considered, Considered::Skip(why));
            assert_eq!(rig.inbox.copied(), CopiedState::Empty, "{why:?}: forgotten");
            drop(press);
        }
        assert!(
            !asked.load(Ordering::SeqCst),
            "no rect for a gesture without a pill"
        );
    }

    #[test]
    fn a_newer_end_in_the_calm_cancels_the_pill_and_comes_back_to_be_considered() {
        let rig = rig();
        rig.selection.select(Some(read_of("hello", None)));
        let newer = SelectionEnd {
            at: Some((10.0, 10.0)),
            ..end()
        };
        let trigger = trigger({
            let selection = rig.selection.clone();
            move |_| {
                // The newer gesture ends while the rect is asked, inside the calm.
                assert!(selection.end(newer));
                None
            }
        });
        let (end, gestures) = rig.gesture(end());
        assert_eq!(
            trigger.consider(&rig.inbox, end, gestures, Instant::now()),
            Considered::Newer((newer, gestures + 1))
        );
    }

    #[test]
    fn an_end_left_waiting_before_a_click_gets_no_pill() {
        let rig = rig();
        rig.selection.select(Some(read_of("hello", None)));
        let older = SelectionEnd {
            at: Some((10.0, 10.0)),
            ..end()
        };
        let trigger = trigger({
            let selection = rig.selection.clone();
            move |_| {
                // While the worker is busy, a selection ends and a click comes before it is taken.
                assert!(selection.end(older));
                assert!(selection.click());
                None
            }
        });
        let (end, gestures) = rig.gesture(end());
        assert_eq!(
            trigger.consider(&rig.inbox, end, gestures, Instant::now()),
            Considered::Skip(NoPill::Newer)
        );
        assert_eq!(rig.inbox.next(Some(Instant::now())).unwrap(), None);
    }

    #[test]
    fn a_click_in_the_calm_cancels_the_pill() {
        let rig = rig();
        rig.selection.select(Some(read_of("hello", None)));
        let (end, gestures) = rig.gesture(end());
        let press = rig.press();
        let trigger = trigger({
            let selection = rig.selection.clone();
            move |_| {
                assert!(selection.click());
                None
            }
        });
        assert_eq!(
            trigger.consider(&rig.inbox, end, gestures, Instant::now()),
            Considered::Skip(NoPill::Newer)
        );
        drop(press);
    }

    #[test]
    fn the_calm_waits_its_time_from_the_end() {
        let rig = rig();
        rig.selection.select(Some(read_of("hello", None)));
        let trigger = Trigger {
            calm: Duration::from_millis(30),
            ..trigger(|_| None)
        };
        let (end, gestures) = rig.gesture(end());
        let came = Instant::now();
        let considered = trigger.consider(&rig.inbox, end, gestures, came);
        assert!(matches!(considered, Considered::Show(_)));
        assert!(
            came.elapsed() >= trigger.calm,
            "not before the calm is over"
        );
    }

    #[test]
    fn only_a_plain_drag_of_read_text_skips_the_calm() {
        let calm = Duration::from_millis(300);
        let text = PillSource::Text {
            text: "hello".into(),
            blocks: Vec::new(),
        };
        let copy = PillSource::CanCopy(offer(None));
        for (kind, source, want) in [
            (GestureKind::Drag, &text, Duration::ZERO),
            (GestureKind::Drag, &copy, calm),
            (GestureKind::Other, &text, calm),
            (GestureKind::Other, &copy, calm),
            (GestureKind::Unknown, &text, calm),
            (GestureKind::Unknown, &copy, calm),
            (GestureKind::Click, &text, calm),
            (GestureKind::Click, &copy, calm),
        ] {
            assert_eq!(calm_for(kind, source, calm), want, "{kind:?}, {source:?}");
        }
    }

    fn drag() -> SelectionEnd {
        SelectionEnd {
            kind: GestureKind::Drag,
            ..end()
        }
    }

    #[test]
    fn a_plain_drag_of_read_text_shows_at_once_and_other_ends_wait_the_calm() {
        let rig = rig();
        let trigger = Trigger {
            calm: Duration::from_secs(1),
            ..trigger(|_| None)
        };
        let consider = |end: SelectionEnd| {
            let (end, gestures) = rig.gesture(end);
            let came = Instant::now();
            let considered = trigger.consider(&rig.inbox, end, gestures, came);
            assert!(matches!(considered, Considered::Show(_)), "{considered:?}");
            came.elapsed()
        };
        rig.selection.select(Some(read_of("hello", None)));
        assert!(
            consider(drag()) < trigger.calm / 2,
            "a drag of read text: at once"
        );
        let double = SelectionEnd {
            kind: GestureKind::Other,
            ..end()
        };
        assert!(consider(double) >= trigger.calm, "a double click waits");
        rig.selection.offer_copy(offer(None), || {});
        assert!(
            consider(drag()) >= trigger.calm,
            "a drag the app's Copy may give waits"
        );
    }

    #[test]
    fn a_newer_end_or_a_click_still_cancels_a_plain_drag() {
        let rig = rig();
        rig.selection.select(Some(read_of("hello", None)));
        let newer = SelectionEnd {
            at: Some((10.0, 10.0)),
            ..drag()
        };
        let waiting = Trigger {
            calm: Duration::from_secs(60),
            ..trigger({
                let selection = rig.selection.clone();
                move |_| {
                    assert!(selection.end(newer));
                    None
                }
            })
        };
        let (end, gestures) = rig.gesture(drag());
        assert_eq!(
            waiting.consider(&rig.inbox, end, gestures, Instant::now()),
            Considered::Newer((newer, gestures + 1)),
            "the newer end waiting is taken first"
        );
        let clicked = Trigger {
            calm: Duration::from_secs(60),
            ..trigger({
                let selection = rig.selection.clone();
                move |_| {
                    assert!(selection.click());
                    None
                }
            })
        };
        let (end, gestures) = rig.gesture(drag());
        assert_eq!(
            clicked.consider(&rig.inbox, end, gestures, Instant::now()),
            Considered::Skip(NoPill::Newer)
        );
    }

    #[test]
    fn a_copy_that_gave_no_text_for_the_gesture_gets_no_pill_and_one_that_did_does() {
        let rig = rig();
        rig.selection.select(Some(read_of("hello", None)));
        let trigger = trigger(|_| None);
        let (end, gestures) = rig.gesture(end());
        let press = rig.press();
        drop(press);
        assert_eq!(
            rig.inbox.copied(),
            CopiedState::NoText,
            "it ended with nothing"
        );
        assert_eq!(
            trigger.consider(&rig.inbox, end, gestures, Instant::now()),
            Considered::Skip(NoPill::CopiedNothing)
        );
        let (end, gestures) = rig.gesture(end);
        let _press = rig.press();
        assert_eq!(rig.inbox.copied(), CopiedState::Awaited);
        assert!(matches!(
            trigger.consider(&rig.inbox, end, gestures, Instant::now()),
            Considered::Show(_)
        ));
        assert_eq!(
            rig.inbox.copied(),
            CopiedState::Awaited,
            "kept for the pill"
        );
    }

    #[test]
    fn a_failed_read_warns_once_and_a_good_read_clears_it() {
        let trigger = trigger(|_| None);
        let failed: Result<Option<Selected>> = Err(anyhow::anyhow!("no permission"));
        trigger.note_read(1, &failed, 1);
        assert!(trigger.denied.get());
        trigger.note_read(2, &failed, 1);
        assert!(trigger.denied.get(), "still denied");
        trigger.note_read(3, &Ok(None), 1);
        assert!(!trigger.denied.get(), "readable again");
    }

    #[test]
    fn the_loop_hands_on_each_candidate_and_ends_when_the_listener_stops() {
        let selection = FakeSelection::default();
        let hub = SelectionHub::new({
            let selection = selection.clone();
            move || Ok(Box::new(selection.clone()))
        });
        let mut listener = hub.listen(|| {}).unwrap();
        listener.set_watching(true).unwrap();
        selection.select(Some(read_of("hello", None)));
        let inbox = listener.inbox();
        let (sent, got) = std::sync::mpsc::channel();
        let counted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let worker = std::thread::spawn({
            let counted = counted.clone();
            move || {
                trigger(|_| None).run(
                    &inbox,
                    || {
                        counted.fetch_add(1, Ordering::SeqCst);
                    },
                    |candidate| sent.send(candidate).unwrap(),
                )
            }
        });
        assert!(selection.end(end()));
        let candidate = got.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(candidate.gestures, 1);
        listener.stop();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !worker.is_finished() {
            assert!(Instant::now() < deadline, "the worker ends");
            std::thread::yield_now();
        }
        assert_eq!(counted.load(Ordering::SeqCst), 1);
    }
}
