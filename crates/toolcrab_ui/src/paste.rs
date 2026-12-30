//! Pasting into the app the user works in: whether a choice pastes at all, the wait for the focus
//! to leave Toolcrab after a surface closed ([`focus_step`], [`after_focus_left`]) and the paste
//! that follows it: of a copy just made ([`paste_after_close`]) or of the clipboard as it is into
//! the app that was in front ([`paste_into_app`]), or of a given text that the clipboard holds only
//! for the paste ([`paste_text`]).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, Context, Global, Window};
use toolcrab_platform::keeper::{self, Kept};
use toolcrab_platform::{Capabilities, Capability, Editability, PASTE_DELAY, Pasteboard, Pid};

use crate::copy::OpenBoard;

/// Tells the platform whenever `window`, one of this app's that can take the keyboard, gains or
/// loses the focus ([`toolcrab_platform::note_window_focus`]). Once per window, as it opens.
pub fn report_focus<T: 'static>(window: &mut Window, cx: &mut Context<T>) {
    let id = window.window_handle().window_id().as_u64();
    toolcrab_platform::note_window_focus(id, window.is_window_active());
    cx.observe_window_activation(window, move |_, window, _| {
        toolcrab_platform::note_window_focus(id, window.is_window_active());
    })
    .detach();
}

/// Tells the platform that a closed window no longer holds the focus ([`report_focus`]). Once at
/// start.
pub fn report_closed_windows(cx: &App) {
    cx.on_window_closed(|_, window| toolcrab_platform::note_window_focus(window.as_u64(), false))
        .detach();
}

/// Whether a choice is to paste: the caller's setting `wanted` is on and the session offers sending
/// the paste keys ([`Capability::SyntheticPaste`]); else it only copies.
pub fn wants_paste(wanted: bool, capabilities: &Capabilities) -> bool {
    wanted && capabilities.offers(Some(Capability::SyntheticPaste))
}

/// Paste only when the user wants it and the system allows posting keys.
pub fn effective_paste(wanted: bool, accessibility_granted: bool) -> bool {
    wanted && accessibility_granted
}

/// How often, after [`PASTE_DELAY`], the focus is checked while Toolcrab still has it.
pub const FOCUS_POLL: Duration = Duration::from_millis(20);
/// How long after [`PASTE_DELAY`] the focus may take to leave Toolcrab (a compositor that hands it
/// back late); still with Toolcrab then, the content is only copied.
pub const FOCUS_WAIT: Duration = Duration::from_millis(400);

/// What to do after waiting `waited` beyond [`PASTE_DELAY`] for the focus to leave Toolcrab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusStep {
    Left,
    /// Check again after [`FOCUS_POLL`].
    Wait,
    Stayed,
}

/// The next step while Toolcrab is the active app (`toolcrab_active`) or not. Only a surface that
/// `closed` hands the focus back, so only then is it waited for, up to [`FOCUS_WAIT`]; a surface
/// that stays open is checked once, as the user may switch to another app meanwhile.
pub fn focus_step(toolcrab_active: bool, closed: bool, waited: Duration) -> FocusStep {
    if !toolcrab_active {
        FocusStep::Left
    } else if !closed || waited >= FOCUS_WAIT {
        FocusStep::Stayed
    } else {
        FocusStep::Wait
    }
}

/// Starts a task that, [`PASTE_DELAY`] after the caller's surface was closed (`closed`) or left
/// open, waits as [`focus_step`] decides and then calls `then` with whether the focus left Toolcrab
/// (`is_active`: whether Toolcrab is the active app, [`toolcrab_platform::this_app_is_active`]
/// outside tests).
pub fn after_focus_left(
    closed: bool,
    is_active: fn() -> bool,
    cx: &mut App,
    then: impl FnOnce(bool, &mut App) + 'static,
) {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(PASTE_DELAY).await;
        let mut waited = Duration::ZERO;
        let left = loop {
            match focus_step(is_active(), closed, waited) {
                FocusStep::Left => break true,
                FocusStep::Stayed => break false,
                FocusStep::Wait => {
                    cx.background_executor().timer(FOCUS_POLL).await;
                    waited += FOCUS_POLL;
                }
            }
        };
        cx.update(|cx| then(left, cx));
    })
    .detach();
}

/// Sends the paste keys once the focus left Toolcrab ([`after_focus_left`]), and only when
/// `pasteboard` changed since `count_before`, its change count before the copy (else the copy
/// failed); `closes` whether the surface really closed. A failed paste is reported in one line;
/// `failed` then gets its error, so the caller can tell the user.
pub fn paste_after_close(
    pasteboard: Box<dyn Pasteboard>,
    count_before: i64,
    closes: bool,
    failed: impl FnOnce(&anyhow::Error) + 'static,
    cx: &mut App,
) {
    paste_after_close_with(
        PasteOs::system(),
        pasteboard,
        count_before,
        closes,
        failed,
        cx,
    );
}

fn paste_after_close_with(
    os: PasteOs,
    pasteboard: Box<dyn Pasteboard>,
    count_before: i64,
    closes: bool,
    failed: impl FnOnce(&anyhow::Error) + 'static,
    cx: &mut App,
) {
    paste_once_left(
        os,
        closes,
        move |_| pasteboard.change_count() != count_before,
        failed,
        cx,
        |_, _| {},
    );
}

/// Pastes the clipboard as it is into the app `shown_for`, the one in front when the caller's
/// surface showed, once the focus left Toolcrab ([`after_focus_left`]) and only while that app is
/// still in front (`front`, read then; [`pastes_into`]); else nothing but a debug line. `closes`
/// and `failed` as for [`paste_after_close`].
pub fn paste_into_app(
    shown_for: Option<Pid>,
    front: impl FnOnce() -> Option<Pid> + 'static,
    closes: bool,
    failed: impl FnOnce(&anyhow::Error) + 'static,
    cx: &mut App,
) {
    paste_into_app_with(PasteOs::system(), shown_for, front, closes, failed, cx);
}

fn paste_into_app_with(
    os: PasteOs,
    shown_for: Option<Pid>,
    front: impl FnOnce() -> Option<Pid> + 'static,
    closes: bool,
    failed: impl FnOnce(&anyhow::Error) + 'static,
    cx: &mut App,
) {
    let still_in_front = move |_: &mut App| {
        let front = front();
        let pastes = pastes_into(shown_for, front);
        if !pastes {
            log::debug!("paste: not pasted, the app in front is {front:?} (was {shown_for:?})");
        }
        pastes
    };
    paste_once_left(os, closes, still_in_front, failed, cx, |_, _| {});
}

/// Whether a paste meant for the app `shown_for` goes to the app in front now (`front`): the same
/// app, both known. `Id` is how the caller names an app (a [`Pid`], an
/// [`AppId`](toolcrab_platform::AppId)).
pub fn pastes_into<Id: PartialEq>(shown_for: Option<Id>, front: Option<Id>) -> bool {
    shown_for.is_some() && shown_for == front
}

/// Whether Paste is offered at a selection where it is `editability`: the place takes text
/// and the session sends the paste keys (`capabilities`) with Accessibility `granted`.
pub fn pastes(editability: Editability, capabilities: &Capabilities, granted: bool) -> bool {
    editability.takes_text() && effective_paste(wants_paste(true, capabilities), granted)
}

/// [`pastes`] with this session's capabilities and permission; the system is asked only where the
/// place takes text.
pub fn system_pastes(editability: Editability) -> bool {
    editability.takes_text()
        && pastes(
            editability,
            &toolcrab_platform::capabilities(),
            toolcrab_platform::accessibility_granted(),
        )
}

/// The OS calls a paste makes; fakes in tests.
#[derive(Clone)]
pub struct PasteOs {
    /// Opens the pasteboard a text is copied to for the paste.
    pub board: OpenBoard,
    /// Whether Toolcrab is the active app.
    pub is_active: fn() -> bool,
    /// Sends the paste keys to the app that has the focus.
    pub send_keys: fn() -> anyhow::Result<()>,
}

impl PasteOs {
    pub fn system() -> Self {
        Self {
            board: Arc::new(toolcrab_platform::system_pasteboard),
            is_active: toolcrab_platform::this_app_is_active,
            send_keys: toolcrab_platform::paste_into_frontmost,
        }
    }
}

/// Pastes `text` into the app in front: copies it concealed, keeping what the clipboard held
/// ([`keeper::copy_keeping`], off the main thread), sends the paste keys once the focus left
/// Toolcrab, and [`keeper::RESTORE_DELAY`] later puts that content back ([`keeper::put_back`]).
/// Whether it started: not when `still_in_front` is false now, and then the clipboard is not
/// touched. `still_in_front` is asked again right before the keys; when false then, when the focus
/// did not leave or the keys fail, the text stays as a plain copy ([`keeper::unconceal`]) the user
/// can paste by hand; `failed` gets a copy or keys error. The wait is that of a closed surface: the
/// caller closes its surface on `true`, a surface that never had the focus, so the app in front
/// keeps it or gets it back. A quit before the put-back puts back at once ([`flush_pending`]). The
/// text is never logged, only its length.
pub fn paste_text(
    os: PasteOs,
    text: String,
    still_in_front: impl Fn() -> bool + 'static,
    failed: impl FnOnce(&anyhow::Error) + 'static,
    cx: &mut App,
) -> bool {
    if !still_in_front() {
        log::debug!("paste: a text is not pasted, the app in front changed");
        return false;
    }
    let id = Pending::next_id(cx);
    let open = os.board.clone();
    let chars = text.chars().count();
    cx.spawn(async move |cx| {
        let copied = cx
            .background_executor()
            .spawn(async move {
                let board = open()?;
                let kept = keeper::copy_keeping(board.as_ref(), &text)?;
                anyhow::Ok((board, kept))
            })
            .await;
        let (board, kept) = match copied {
            Ok(copied) => copied,
            Err(error) => {
                log::error!("paste: cannot copy a text of {chars} chars: {error:#}");
                failed(&error);
                return;
            }
        };
        cx.update(|cx| {
            cx.global_mut::<Pending>().copies.insert(
                id,
                Copy {
                    board,
                    kept,
                    pasted: false,
                },
            );
            let may_paste = move |cx: &mut App| {
                cx.global::<Pending>().copies.contains_key(&id) && still_in_front()
            };
            paste_once_left(os, true, may_paste, failed, cx, move |sent, cx| {
                if sent {
                    pasted(id, cx);
                } else if let Some(copy) = Pending::take(id, cx) {
                    log::info!(
                        "paste: not pasted, a text of {chars} chars is left as a plain copy"
                    );
                    in_background(copy, cx);
                }
            });
        });
    })
    .detach();
    true
}

/// The keys of the copy `id` went out: [`keeper::RESTORE_DELAY`] later what the clipboard held goes
/// back.
fn pasted(id: u64, cx: &mut App) {
    if let Some(copy) = cx.global_mut::<Pending>().copies.get_mut(&id) {
        copy.pasted = true;
    }
    cx.spawn(async move |cx| {
        cx.background_executor().timer(keeper::RESTORE_DELAY).await;
        cx.update(|cx| {
            if let Some(copy) = Pending::take(id, cx) {
                in_background(copy, cx);
            }
        });
    })
    .detach();
}

/// A copy for a paste not yet done with: its keys still to go out, or its put-back.
struct Copy {
    board: Box<dyn Pasteboard>,
    kept: Kept,
    /// The keys went out: what the clipboard held goes back, else the text stays as a plain copy.
    pasted: bool,
}

impl Copy {
    /// Puts back what the clipboard held once pasted, else leaves the text as a plain copy.
    fn finish(self) {
        let done = if self.pasted {
            keeper::put_back(self.board.as_ref(), &self.kept)
        } else {
            keeper::unconceal(self.board.as_ref(), &self.kept)
        };
        if let Err(error) = done {
            log::error!("paste: cannot finish with the clipboard: {error:#}");
        }
    }
}

fn in_background(copy: Copy, cx: &App) {
    cx.background_executor()
        .spawn(async move { copy.finish() })
        .detach();
}

/// The copies of [`paste_text`] not yet done with. A copy leaves it before anything acts on it, so
/// the restore timer and the quit never both act on one.
#[derive(Default)]
struct Pending {
    copies: HashMap<u64, Copy>,
    next: u64,
}

impl Global for Pending {}

impl Pending {
    /// A new copy's id; the first one sets the store up.
    fn next_id(cx: &mut App) -> u64 {
        let pending = cx.default_global::<Pending>();
        pending.next += 1;
        pending.next
    }

    fn take(id: u64, cx: &mut App) -> Option<Copy> {
        cx.global_mut::<Pending>().copies.remove(&id)
    }
}

/// At quit: a put-back still to come is done at once, and a copy whose keys did not go out is left
/// as a plain copy. On the main thread, as the app ends right after. Call it before the put-back is
/// released for the next run ([`Pasteboard::release_put_back`]).
pub fn flush_pending(cx: &mut App) {
    if !cx.has_global::<Pending>() {
        return;
    }
    let copies = std::mem::take(&mut cx.global_mut::<Pending>().copies);
    for (_, copy) in copies {
        copy.finish();
    }
}

/// Once the focus left Toolcrab ([`after_focus_left`]) and `may_paste` allows it then, sends the
/// paste keys; a failure is logged in one line and handed to `failed`. `sent` is told whether the
/// keys went out.
fn paste_once_left(
    os: PasteOs,
    closes: bool,
    may_paste: impl FnOnce(&mut App) -> bool + 'static,
    failed: impl FnOnce(&anyhow::Error) + 'static,
    cx: &mut App,
    sent: impl FnOnce(bool, &mut App) + 'static,
) {
    after_focus_left(closes, os.is_active, cx, move |left, cx| {
        let went = left
            && may_paste(cx)
            && match (os.send_keys)() {
                Ok(()) => true,
                Err(error) => {
                    log::error!("cannot paste: {error:#}");
                    failed(&error);
                    false
                }
            };
        sent(went, cx);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choosing_pastes_only_where_the_paste_keys_can_be_sent() {
        use toolcrab_platform::Support;
        let without = Capabilities::ALL.with(Capability::SyntheticPaste, Support::Absent);
        let limited =
            Capabilities::NONE.with(Capability::SyntheticPaste, Support::Limited("platform.x"));
        assert!(wants_paste(true, &Capabilities::ALL));
        assert!(wants_paste(true, &limited), "a limit still pastes");
        assert!(!wants_paste(true, &without));
        assert!(!wants_paste(true, &Capabilities::NONE));
        for capabilities in [Capabilities::ALL, without, limited] {
            assert!(
                !wants_paste(false, &capabilities),
                "the setting off never pastes"
            );
        }
    }

    #[test]
    fn effective_paste_needs_both_the_setting_and_the_permission() {
        assert!(effective_paste(true, true));
        assert!(!effective_paste(true, false), "no permission: copy only");
        assert!(!effective_paste(false, true), "switched off");
        assert!(!effective_paste(false, false));
    }

    #[test]
    fn the_clipboard_is_pasted_only_into_the_app_still_in_front() {
        let (shown_for, other) = (Some(Pid(42)), Some(Pid(7)));
        assert!(pastes_into(shown_for, shown_for));
        assert!(
            !pastes_into(shown_for, other),
            "another app came to the front"
        );
        assert!(
            !pastes_into(shown_for, None),
            "the app in front is not known"
        );
        assert!(!pastes_into(None, other), "not known where it showed");
        assert!(!pastes_into::<Pid>(None, None));
    }

    #[test]
    fn a_text_is_pasted_only_into_the_app_still_in_front_by_its_app_id() {
        use toolcrab_platform::AppId;
        let (shown_for, other) = (
            Some(AppId::bundle("com.example.Notes")),
            Some(AppId::bundle("com.example.Mail")),
        );
        assert!(pastes_into(shown_for.clone(), shown_for.clone()));
        assert!(!pastes_into(shown_for.clone(), other.clone()));
        assert!(!pastes_into(shown_for, None));
        assert!(!pastes_into(None, other));
        assert!(!pastes_into::<AppId>(None, None));
    }

    #[test]
    fn paste_is_offered_where_the_place_takes_text_and_a_paste_can_work() {
        use toolcrab_platform::Support;
        let all = Capabilities::ALL;
        let without = all.with(Capability::SyntheticPaste, Support::Absent);
        for editability in [Editability::Editable, Editability::Unknown] {
            assert!(pastes(editability, &all, true), "{editability:?}");
            assert!(
                !pastes(editability, &without, true),
                "{editability:?}: the session sends no paste keys"
            );
            assert!(
                !pastes(editability, &all, false),
                "{editability:?}: no Accessibility"
            );
        }
        assert!(
            !pastes(Editability::ReadOnly, &all, true),
            "the place takes no text"
        );
        assert!(!system_pastes(Editability::ReadOnly));
    }

    const JUST_BELOW: Duration = FOCUS_WAIT.saturating_sub(Duration::from_millis(1));

    #[test]
    fn the_focus_counts_as_left_as_soon_as_toolcrab_lost_it() {
        for closed in [true, false] {
            for waited in [Duration::ZERO, JUST_BELOW, FOCUS_WAIT, FOCUS_WAIT * 2] {
                assert_eq!(
                    focus_step(false, closed, waited),
                    FocusStep::Left,
                    "the focus is checked before the time is ({closed}, {waited:?})"
                );
            }
        }
    }

    #[test]
    fn a_closed_surface_waits_a_while_for_the_focus() {
        let step = |waited| focus_step(true, true, waited);
        assert_eq!(step(Duration::ZERO), FocusStep::Wait);
        assert_eq!(step(FOCUS_POLL), FocusStep::Wait);
        assert_eq!(step(JUST_BELOW), FocusStep::Wait);
        assert_eq!(step(FOCUS_WAIT), FocusStep::Stayed, "at the limit");
        assert_eq!(step(FOCUS_WAIT + FOCUS_POLL), FocusStep::Stayed);
    }

    #[test]
    fn an_open_surface_is_checked_once_and_never_waited_for() {
        let step = |waited| focus_step(true, false, waited);
        assert_eq!(
            step(Duration::ZERO),
            FocusStep::Stayed,
            "the user may switch to another app while the window stays"
        );
        assert_eq!(step(JUST_BELOW), FocusStep::Stayed);
        assert_eq!(step(FOCUS_WAIT), FocusStep::Stayed);
        assert_eq!(step(FOCUS_WAIT + FOCUS_POLL), FocusStep::Stayed);
    }

    mod waiting {
        use std::cell::Cell;

        use gpui::TestAppContext;

        use super::*;

        thread_local! {
            static CHECKS: Cell<u32> = const { Cell::new(0) };
            static ACTIVE_FOR: Cell<u32> = const { Cell::new(0) };
            static LEFT: Cell<Option<bool>> = const { Cell::new(None) };
        }

        /// Toolcrab keeps the focus for its first `ACTIVE_FOR` checks.
        fn active() -> bool {
            let checks = CHECKS.with(|checks| {
                checks.set(checks.get() + 1);
                checks.get()
            });
            checks <= ACTIVE_FOR.with(Cell::get)
        }

        fn checks() -> u32 {
            CHECKS.with(Cell::get)
        }

        fn wait(closed: bool, active_for: u32, cx: &mut TestAppContext) {
            CHECKS.with(|checks| checks.set(0));
            ACTIVE_FOR.with(|limit| limit.set(active_for));
            LEFT.with(|left| left.set(None));
            cx.update(|cx| {
                after_focus_left(closed, active, cx, |left, _| {
                    LEFT.with(|cell| {
                        assert_eq!(cell.get(), None, "told once");
                        cell.set(Some(left));
                    })
                })
            });
        }

        fn after(elapsed: Duration, cx: &mut TestAppContext) -> Option<bool> {
            cx.executor().advance_clock(elapsed);
            cx.run_until_parked();
            LEFT.with(Cell::get)
        }

        #[gpui::test]
        fn nothing_is_checked_before_the_delay(cx: &mut TestAppContext) {
            wait(true, 0, cx);
            assert_eq!(after(PASTE_DELAY - Duration::from_millis(1), cx), None);
            assert_eq!(checks(), 0);
            assert_eq!(after(Duration::from_millis(1), cx), Some(true), "at once");
            assert_eq!(checks(), 1);
        }

        #[gpui::test]
        fn a_closed_surface_is_waited_for_poll_by_poll(cx: &mut TestAppContext) {
            wait(true, 2, cx);
            assert_eq!(after(PASTE_DELAY + FOCUS_POLL, cx), None, "still active");
            assert_eq!(after(FOCUS_POLL, cx), Some(true));
            assert_eq!(checks(), 3);
        }

        #[gpui::test]
        fn a_closed_surface_is_given_up_at_the_limit(cx: &mut TestAppContext) {
            wait(true, u32::MAX, cx);
            assert_eq!(after(PASTE_DELAY + FOCUS_WAIT - FOCUS_POLL, cx), None);
            assert_eq!(after(FOCUS_POLL, cx), Some(false));
            let given_up = checks();
            assert_eq!(after(FOCUS_WAIT, cx), Some(false));
            assert_eq!(checks(), given_up, "no check after giving up");
        }

        #[gpui::test]
        fn an_open_surface_is_checked_once(cx: &mut TestAppContext) {
            wait(false, u32::MAX, cx);
            assert_eq!(after(PASTE_DELAY, cx), Some(false));
            assert_eq!(after(FOCUS_WAIT, cx), Some(false));
            assert_eq!(checks(), 1);
            wait(false, 0, cx);
            assert_eq!(after(PASTE_DELAY, cx), Some(true), "the user switched");
        }
    }

    mod sequence {
        use std::cell::{Cell, RefCell};
        use std::rc::Rc;

        use gpui::TestAppContext;
        use toolcrab_core::testing::{capture_logs, logged};
        use toolcrab_platform::keeper::{Board, RESTORE_DELAY};
        use toolcrab_platform::{PasteboardContent, PasteboardRead, RichText};

        use super::*;
        use crate::testing::SharedBoard;

        type Held = Option<(PasteboardContent, bool)>;

        thread_local! {
            static ACTIVE: Cell<bool> = const { Cell::new(false) };
            static KEYS_FAIL: Cell<bool> = const { Cell::new(false) };
            static BOARD: RefCell<Option<SharedBoard>> = const { RefCell::new(None) };
            /// What the board held each time the keys went out.
            static KEYS: RefCell<Vec<Held>> = const { RefCell::new(Vec::new()) };
        }

        fn active() -> bool {
            ACTIVE.with(Cell::get)
        }

        fn keys() -> anyhow::Result<()> {
            let held = BOARD.with(|board| board.borrow().as_ref().and_then(|b| b.0.held()));
            KEYS.with(|keys| keys.borrow_mut().push(held));
            if KEYS_FAIL.with(Cell::get) {
                anyhow::bail!("no keys");
            }
            Ok(())
        }

        fn sent_keys() -> Vec<Held> {
            KEYS.with(|keys| keys.borrow().clone())
        }

        fn text(text: &str) -> PasteboardContent {
            PasteboardContent::Text(text.into())
        }

        fn read(held: &str) -> PasteboardRead {
            PasteboardRead::Content {
                content: text(held),
                source_app: None,
                rich: RichText::default(),
            }
        }

        /// A board holding the user's "X", the fakes reset: Toolcrab not active, keys that work.
        fn setup() -> (SharedBoard, PasteOs) {
            let board = SharedBoard::new(Board::holding(read("X")));
            ACTIVE.with(|active| active.set(false));
            KEYS_FAIL.with(|fail| fail.set(false));
            KEYS.with(|keys| keys.borrow_mut().clear());
            BOARD.with(|cell| *cell.borrow_mut() = Some(board.clone()));
            let os = PasteOs {
                board: board.open(),
                is_active: active,
                send_keys: keys,
            };
            (board, os)
        }

        /// A check that answers what `front` holds when asked.
        fn front_check(front: &Rc<Cell<bool>>) -> impl Fn() -> bool + 'static {
            let front = front.clone();
            move || front.get()
        }

        fn errors() -> (
            Rc<RefCell<Vec<String>>>,
            impl FnOnce(&anyhow::Error) + 'static,
        ) {
            let errors = Rc::new(RefCell::new(Vec::new()));
            let into = errors.clone();
            (errors, move |error: &anyhow::Error| {
                into.borrow_mut().push(format!("{error}"))
            })
        }

        fn paste(
            os: &PasteOs,
            text: &str,
            front: &Rc<Cell<bool>>,
            cx: &mut TestAppContext,
        ) -> bool {
            let (os, text, check) = (os.clone(), text.to_string(), front_check(front));
            cx.update(|cx| paste_text(os, text, check, |_| {}, cx))
        }

        fn after(elapsed: Duration, cx: &mut TestAppContext) {
            cx.executor().advance_clock(elapsed);
            cx.run_until_parked();
        }

        /// Long enough for the copy and the keys, short of `RESTORE_DELAY`.
        const KEYS_OUT: Duration = PASTE_DELAY;

        #[gpui::test]
        fn nothing_is_touched_when_the_app_left_before(cx: &mut TestAppContext) {
            let (board, os) = setup();
            let front = Rc::new(Cell::new(false));
            assert!(!paste(&os, "T", &front, cx));
            after(RESTORE_DELAY * 2, cx);
            assert!(board.0.writes().is_empty());
            assert!(board.0.read_limits.lock().unwrap().is_empty(), "not read");
            assert!(sent_keys().is_empty());
        }

        #[gpui::test]
        fn pasted_and_put_back(cx: &mut TestAppContext) {
            let (board, os) = setup();
            let front = Rc::new(Cell::new(true));
            assert!(paste(&os, "T", &front, cx));
            after(KEYS_OUT, cx);
            assert_eq!(sent_keys(), [Some((text("T"), true))], "concealed");
            after(RESTORE_DELAY - Duration::from_millis(1), cx);
            assert_eq!(board.0.held(), Some((text("T"), true)), "not yet");
            after(Duration::from_millis(1), cx);
            assert_eq!(board.0.held(), Some((text("X"), true)), "put back");
            assert_eq!(sent_keys().len(), 1);
        }

        #[gpui::test]
        fn the_app_left_before_the_keys_leaves_a_plain_copy(cx: &mut TestAppContext) {
            let (board, os) = setup();
            let front = Rc::new(Cell::new(true));
            assert!(paste(&os, "T", &front, cx));
            front.set(false);
            after(RESTORE_DELAY * 2, cx);
            assert!(sent_keys().is_empty());
            assert_eq!(board.0.held(), Some((text("T"), false)));
        }

        #[gpui::test]
        fn the_focus_stayed_leaves_a_plain_copy(cx: &mut TestAppContext) {
            let (board, os) = setup();
            ACTIVE.with(|active| active.set(true));
            let front = Rc::new(Cell::new(true));
            assert!(paste(&os, "T", &front, cx));
            after(RESTORE_DELAY * 2, cx);
            assert!(sent_keys().is_empty());
            assert_eq!(board.0.held(), Some((text("T"), false)));
        }

        #[gpui::test]
        fn failed_keys_leave_a_plain_copy_and_tell(cx: &mut TestAppContext) {
            let (board, os) = setup();
            KEYS_FAIL.with(|fail| fail.set(true));
            let (errors, failed) = errors();
            let check = front_check(&Rc::new(Cell::new(true)));
            assert!(cx.update(|cx| paste_text(os, "T".into(), check, failed, cx)));
            after(RESTORE_DELAY * 2, cx);
            assert_eq!(sent_keys().len(), 1);
            assert_eq!(*errors.borrow(), ["no keys"]);
            assert_eq!(board.0.held(), Some((text("T"), false)));
        }

        #[gpui::test]
        fn a_board_that_cannot_be_opened_is_told_and_leaves_nothing_pending(
            cx: &mut TestAppContext,
        ) {
            let (board, mut os) = setup();
            os.board = Arc::new(|| anyhow::bail!("no pasteboard"));
            let (errors, failed) = errors();
            let check = front_check(&Rc::new(Cell::new(true)));
            assert!(cx.update(|cx| paste_text(os, "T".into(), check, failed, cx)));
            after(RESTORE_DELAY * 2, cx);
            assert_eq!(*errors.borrow(), ["no pasteboard"]);
            assert!(sent_keys().is_empty());
            assert!(cx.update(|cx| cx.global::<Pending>().copies.is_empty()));
            cx.update(flush_pending);
            assert!(board.0.writes().is_empty());
        }

        #[gpui::test]
        fn a_copy_refused_after_the_clear_gives_back_the_users_content_and_tells(
            cx: &mut TestAppContext,
        ) {
            let (board, os) = setup();
            *board.0.refusing.lock().unwrap() = vec!["refused"];
            let (errors, failed) = errors();
            let check = front_check(&Rc::new(Cell::new(true)));
            assert!(cx.update(|cx| paste_text(os, "T".into(), check, failed, cx)));
            after(RESTORE_DELAY * 2, cx);
            assert_eq!(*errors.borrow(), ["refused"]);
            assert!(sent_keys().is_empty());
            assert_eq!(board.0.held(), Some((text("X"), true)));
        }

        #[gpui::test]
        fn the_log_tells_what_became_of_the_paste_never_the_text(cx: &mut TestAppContext) {
            capture_logs();
            const MARKER: &str = "ui-paste-marker-5c19e7";
            let (_, os) = setup();
            let front = Rc::new(Cell::new(true));
            assert!(paste(&os, MARKER, &front, cx));
            after(RESTORE_DELAY * 2, cx);
            assert_eq!(sent_keys().len(), 1, "pasted");

            let (board, os) = setup();
            assert!(paste(&os, MARKER, &front, cx));
            front.set(false);
            after(RESTORE_DELAY * 2, cx);
            assert_eq!(board.0.held(), Some((text(MARKER), false)), "not pasted");

            let (board, os) = setup();
            *board.0.refusing.lock().unwrap() = vec!["refused"];
            front.set(true);
            assert!(paste(&os, MARKER, &front, cx));
            after(RESTORE_DELAY * 2, cx);
            let lines = logged();
            let chars = MARKER.chars().count();
            for line in [
                format!("paste: not pasted, a text of {chars} chars is left as a plain copy"),
                format!("paste: cannot copy a text of {chars} chars: refused"),
            ] {
                assert!(lines.iter().any(|logged| logged.contains(&line)), "{line}");
            }
            assert!(lines.iter().all(|line| !line.contains(MARKER)));
        }

        #[gpui::test]
        fn a_copy_of_the_user_meanwhile_is_not_written_over(cx: &mut TestAppContext) {
            let (board, os) = setup();
            let front = Rc::new(Cell::new(true));
            assert!(paste(&os, "T", &front, cx));
            after(KEYS_OUT, cx);
            board.0.copy_elsewhere(read("Y"));
            let writes = board.0.writes().len();
            after(RESTORE_DELAY * 2, cx);
            assert_eq!(board.0.writes().len(), writes, "nothing written");
        }

        #[gpui::test]
        fn two_pastes_within_the_delay_put_back_the_users_content(cx: &mut TestAppContext) {
            let (board, os) = setup();
            let front = Rc::new(Cell::new(true));
            assert!(paste(&os, "T1", &front, cx));
            after(KEYS_OUT, cx);
            assert!(paste(&os, "T2", &front, cx));
            after(KEYS_OUT, cx);
            assert_eq!(
                sent_keys(),
                [Some((text("T1"), true)), Some((text("T2"), true))]
            );
            after(RESTORE_DELAY * 2, cx);
            assert_eq!(board.0.held(), Some((text("X"), true)));
        }

        #[gpui::test]
        fn a_quit_puts_back_at_once_and_the_timer_then_writes_nothing(cx: &mut TestAppContext) {
            let (board, os) = setup();
            let front = Rc::new(Cell::new(true));
            assert!(paste(&os, "T", &front, cx));
            after(KEYS_OUT, cx);
            cx.update(flush_pending);
            assert_eq!(board.0.held(), Some((text("X"), true)), "at once");
            let writes = board.0.writes().len();
            after(RESTORE_DELAY * 2, cx);
            assert_eq!(board.0.writes().len(), writes);
        }

        #[gpui::test]
        fn a_quit_before_the_keys_leaves_a_plain_copy_and_no_keys(cx: &mut TestAppContext) {
            let (board, os) = setup();
            let front = Rc::new(Cell::new(true));
            assert!(paste(&os, "T", &front, cx));
            cx.run_until_parked();
            assert_eq!(board.0.held(), Some((text("T"), true)), "copied");
            cx.update(flush_pending);
            assert_eq!(board.0.held(), Some((text("T"), false)));
            after(RESTORE_DELAY * 2, cx);
            assert!(sent_keys().is_empty());
            assert_eq!(board.0.held(), Some((text("T"), false)));
        }

        #[gpui::test]
        fn a_copy_paste_sends_the_keys_only_once_the_copy_changed_the_board(
            cx: &mut TestAppContext,
        ) {
            for (active, copied, keys) in [(false, true, 1), (false, false, 0), (true, true, 0)] {
                let (board, os) = setup();
                ACTIVE.with(|cell| cell.set(active));
                let before = board.0.change_count();
                if copied {
                    board.0.copy_elsewhere(read("copy"));
                }
                let pasteboard = Box::new(board.clone());
                cx.update(|cx| {
                    paste_after_close_with(os, pasteboard, before, true, |_| {}, cx);
                });
                after(PASTE_DELAY + FOCUS_WAIT * 2, cx);
                assert_eq!(sent_keys().len(), keys, "{active} {copied}");
            }
        }

        #[gpui::test]
        fn a_clipboard_paste_sends_the_keys_only_into_the_app_still_in_front(
            cx: &mut TestAppContext,
        ) {
            let shown_for = Some(Pid(42));
            for (active, front, keys) in [
                (false, shown_for, 1),
                (false, Some(Pid(7)), 0),
                (true, shown_for, 0),
            ] {
                let (_, os) = setup();
                ACTIVE.with(|cell| cell.set(active));
                cx.update(|cx| {
                    paste_into_app_with(os, shown_for, move || front, true, |_| {}, cx);
                });
                after(PASTE_DELAY + FOCUS_WAIT * 2, cx);
                assert_eq!(sent_keys().len(), keys, "{active} {front:?}");
            }
        }

        #[gpui::test]
        fn a_failed_paste_of_the_old_entries_is_told(cx: &mut TestAppContext) {
            let (_, os) = setup();
            KEYS_FAIL.with(|fail| fail.set(true));
            let (errors, failed) = errors();
            cx.update(|cx| {
                paste_into_app_with(os, Some(Pid(1)), || Some(Pid(1)), true, failed, cx)
            });
            after(PASTE_DELAY, cx);
            assert_eq!(*errors.borrow(), ["no keys"]);
        }
    }

    #[test]
    fn the_focus_wait_is_a_few_polls_and_short() {
        assert!(FOCUS_POLL < FOCUS_WAIT);
        assert!(FOCUS_WAIT.as_millis() / FOCUS_POLL.as_millis() >= 5);
        assert!(PASTE_DELAY + FOCUS_WAIT <= Duration::from_millis(600));
    }

    #[test]
    fn the_delay_is_short_enough_to_feel_immediate() {
        assert!(PASTE_DELAY >= Duration::from_millis(20));
        assert!(PASTE_DELAY <= Duration::from_millis(200));
    }
}
