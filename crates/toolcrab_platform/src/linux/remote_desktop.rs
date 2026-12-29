//! The rules of pasting through the portal's RemoteDesktop
//! (<https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.RemoteDesktop.html>),
//! as plain Rust so they are tested on every OS: when pasting is offered, the permission a stored
//! restore token gives, what a session's outcome does to the token, the keys of a paste and
//! where the token is kept.
//!
//! The portal asks the user once (a dialog) and then hands out a restore token that starts the
//! next session without asking. Each token works once: every start returns the next one.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError, mpsc};
use std::time::Duration;

use crate::{Permission, Support};

/// `AvailableDeviceTypes` and `SelectDevices` bit of a keyboard.
pub const KEYBOARD: u32 = 1;
/// The lowest RemoteDesktop version whose sessions can be restored with a token.
pub const RESTORE_VERSION: u32 = 2;
/// evdev `KEY_LEFTCTRL`.
pub const CTRL: u32 = 29;
/// evdev `KEY_V`: the `v` key of a US layout, sent when no layout says otherwise.
pub const V_FALLBACK: u32 = 47;
/// evdev `KEY_ENTER`, the same key on every layout.
pub const ENTER: u32 = 28;
/// The keysym `Control_L`.
pub const KEYSYM_CTRL: u32 = 0xffe3;
/// The keysym `v`.
pub const KEYSYM_V: u32 = 0x76;
/// X keycodes are evdev codes plus this.
const X_KEYCODE_OFFSET: u32 = 8;
/// The keysyms `v` and `V`.
const KEYSYMS_V: [u32; 2] = [KEYSYM_V, 0x56];
/// The longest token kept; a GNOME token is a UUID.
const TOKEN_MAX: usize = 1024;
/// How long a paste's session may take from its creation to its start and still send the keys:
/// a restored session starts in tens of milliseconds, so a longer start means the portal showed
/// its dialog (a stale or revoked token) and the focus has moved. Time spent queued behind the
/// previous job is not counted: it is no dialog.
pub const START_LIMIT: Duration = Duration::from_millis(1500);
/// How long after they were asked for the keys may still go out, queue and start counted: the
/// one who asked (the dictation) gives up on them later than this, so keys never go out after it
/// said they failed. Long enough for an Enter queued behind its paste's
/// slow session close.
pub const KEYS_LIMIT: Duration = Duration::from_millis(2500);

/// What the session bus says of the portal, asked without starting it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortalSeen {
    /// Running; its RemoteDesktop `version` and `AvailableDeviceTypes`, `None` when unknown.
    Running {
        version: Option<u32>,
        device_types: Option<u32>,
    },
    /// Not running, but the bus starts it on the first call.
    Startable,
    Missing,
}

/// Whether a RemoteDesktop of `version` offering `device_types` restores keyboard sessions.
pub fn serves_paste(version: Option<u32>, device_types: Option<u32>) -> bool {
    let restores = version.is_some_and(|version| version >= RESTORE_VERSION);
    let keyboard = device_types.is_some_and(|types| types & KEYBOARD != 0);
    restores && keyboard
}

/// Whether pasting is offered: the portal serves it ([`serves_paste`]) or the bus starts it (the
/// paste thread checks it then), and an X server is reachable (it tells the focused window and
/// the keyboard layout).
pub fn paste_support(seen: PortalSeen, x11_reachable: bool) -> Support {
    let portal = match seen {
        PortalSeen::Running {
            version,
            device_types,
        } => serves_paste(version, device_types),
        PortalSeen::Startable => true,
        PortalSeen::Missing => false,
    };
    if portal && x11_reachable {
        Support::Available
    } else {
        Support::Absent
    }
}

/// The permission while pasting is `offered`: granted while a restore token is stored.
pub fn permission(offered: bool, has_token: bool) -> Permission {
    match (offered, has_token) {
        (false, _) => Permission::NotNeeded,
        (true, true) => Permission::Granted,
        (true, false) => Permission::Missing { can_request: true },
    }
}

/// Why a job was not queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unqueued {
    /// Pasting is not offered.
    Absent,
    /// The thread was never prepared, did not start or ended.
    Stopped,
}

/// The queue of a thread that starts at the first job sent while pasting is offered, so an offer
/// made after [`Self::prepare`] counts too. It starts at most once, with the `S` prepared for it.
#[derive(Debug)]
pub struct JobQueue<S, J>(Mutex<QueueState<S, J>>);

#[derive(Debug)]
struct QueueState<S, J> {
    prepared: Option<S>,
    jobs: Option<mpsc::Sender<J>>,
}

impl<S, J> Default for JobQueue<S, J> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S, J> JobQueue<S, J> {
    pub const fn new() -> Self {
        Self(Mutex::new(QueueState {
            prepared: None,
            jobs: None,
        }))
    }

    /// Keeps what the thread needs to start; later calls do nothing.
    pub fn prepare(&self, with: S) {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if state.prepared.is_none() && state.jobs.is_none() {
            state.prepared = Some(with);
        }
    }

    /// Queues `job`, giving it back when that fails. `start` spawns the thread that serves the
    /// receiver; it runs only for the job that starts it, and drops the receiver if it cannot.
    pub fn send(
        &self,
        job: J,
        offered: bool,
        start: impl FnOnce(S, mpsc::Receiver<J>),
    ) -> Result<(), (J, Unqueued)> {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if offered && let Some(with) = state.prepared.take() {
            let (jobs, queued) = mpsc::channel();
            start(with, queued);
            state.jobs = Some(jobs);
        }
        match &state.jobs {
            Some(jobs) => jobs
                .send(job)
                .map_err(|unsent| (unsent.0, Unqueued::Stopped)),
            None if offered => Err((job, Unqueued::Stopped)),
            None => Err((job, Unqueued::Absent)),
        }
    }
}

/// How a session's start ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// It started; the next restore token, if the portal gave one, and whether the user let the
    /// session use the keyboard (GNOME's dialog has it switched off until the user turns it on).
    Started {
        token: Option<String>,
        keyboard: bool,
    },
    /// The start was cancelled or failed: the stored token, if any, was refused.
    Refused,
    /// No start was asked (no portal, no session): the stored token was not used.
    Unreached,
}

/// What to do with the stored token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenChange {
    Keep,
    Store(String),
    Forget,
}

/// What `outcome` does to the stored token. A start spends the token it was given, so a start
/// without a new one leaves none; a refused one is not tried again (the next paste would ask);
/// a token of a session without the keyboard would restore a session that types nothing.
pub fn token_change(outcome: Outcome) -> TokenChange {
    match outcome {
        Outcome::Started {
            token,
            keyboard: true,
        } => token
            .as_deref()
            .and_then(parse_token)
            .map_or(TokenChange::Forget, TokenChange::Store),
        Outcome::Started {
            keyboard: false, ..
        }
        | Outcome::Refused => TokenChange::Forget,
        Outcome::Unreached => TokenChange::Keep,
    }
}

/// Whether the keys of a job go out after its session ended as `outcome`, started
/// `since_created` after its creation ([`START_LIMIT`]) and `since_asked` after the keys were
/// asked for ([`KEYS_LIMIT`]); else why not, for the one who asked.
pub fn keys_due(
    outcome: &Outcome,
    since_asked: Duration,
    since_created: Duration,
) -> Result<(), &'static str> {
    match outcome {
        Outcome::Started {
            keyboard: false, ..
        } => Err("the keyboard was not allowed at the portal"),
        Outcome::Started { .. } if since_created > START_LIMIT => {
            Err("the portal answered too late, the focus may have moved")
        }
        Outcome::Started { .. } if since_asked > KEYS_LIMIT => {
            Err("the keys waited too long behind the previous paste")
        }
        Outcome::Started { .. } => Ok(()),
        Outcome::Refused => Err("the portal refused the session"),
        Outcome::Unreached => Err("the RemoteDesktop portal could not be reached"),
    }
}

/// How the keys of a paste are sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteKeys {
    /// As keysyms, which the compositor finds in the current layout group.
    Keysym,
    /// As evdev codes, `v` at this code: the compositor drops a keysym the current group lacks.
    Keycode(u32),
}

/// How to send Ctrl+V with the X core keyboard mapping (`GetKeyboardMapping` from `min_keycode`,
/// `per_keycode` keysyms each), whose first two layout groups are columns 0–1 and 2–3 (later
/// groups have no fixed column and are not read). The active group is unknown, so keysyms only
/// when every group has `v`; else the code of `v` in the first group that has it, [`V_FALLBACK`]
/// when none has (apps fall back to the Latin group for shortcuts).
///
/// Decision record: `docs/adr/0016-synthetic-keys.md`.
pub fn paste_keys_for(min_keycode: u8, per_keycode: u8, keysyms: &[u32]) -> PasteKeys {
    let per_keycode = usize::from(per_keycode);
    if per_keycode == 0 {
        return PasteKeys::Keycode(V_FALLBACK);
    }
    let rows = || keysyms.chunks(per_keycode);
    let second_exists = rows().any(|row| group(row, 1).any(|keysym| keysym != 0));
    let groups = if second_exists { 2 } else { 1 };
    let v_rows: Vec<Option<usize>> = (0..groups)
        .map(|index| {
            rows().position(|row| group(row, index).any(|keysym| KEYSYMS_V.contains(&keysym)))
        })
        .collect();
    if v_rows.iter().all(Option::is_some) {
        return PasteKeys::Keysym;
    }
    let evdev = v_rows
        .into_iter()
        .flatten()
        .find_map(|index| (u32::from(min_keycode) + index as u32).checked_sub(X_KEYCODE_OFFSET));
    PasteKeys::Keycode(evdev.unwrap_or(V_FALLBACK))
}

/// The keysyms of layout group `index` (0 or 1) in a core mapping's `row`.
fn group(row: &[u32], index: usize) -> impl Iterator<Item = u32> + '_ {
    row.iter().skip(index * 2).take(2).copied()
}

/// The keys of a paste, `(code or keysym, pressed)`: Ctrl down, `v` down and up, Ctrl up, all
/// in the one mode of `keys`.
pub fn paste_keys(keys: PasteKeys) -> [(u32, bool); 4] {
    let (ctrl, v) = match keys {
        PasteKeys::Keysym => (KEYSYM_CTRL, KEYSYM_V),
        PasteKeys::Keycode(v) => (CTRL, v),
    };
    [(ctrl, true), (v, true), (v, false), (ctrl, false)]
}

/// The keys of an Enter, `(code, pressed)`: down and up, sent as evdev codes.
pub fn enter_keys() -> [(u32, bool); 2] {
    [(ENTER, true), (ENTER, false)]
}

/// A stored token's text as a token: trimmed, printable ASCII without spaces, not too long.
pub fn parse_token(text: &str) -> Option<String> {
    let token = text.trim();
    let valid = !token.is_empty()
        && token.len() <= TOKEN_MAX
        && token.bytes().all(|byte| byte.is_ascii_graphic());
    valid.then(|| token.to_string())
}

/// Where the restore token is kept under the app's `state` folder.
pub fn token_path(state: &Path) -> PathBuf {
    state.join("paste").join("restore-token")
}

/// The token stored at `path`; `None` when there is none or it is not a token.
pub fn read_token(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .as_deref()
        .and_then(parse_token)
}

/// The restore token: the file at `path` (owner-only, replaced atomically) and, while that file
/// cannot be written, the token in memory. A file that could not be replaced or removed may hold
/// a spent token, so it is not read again until a write succeeds.
#[derive(Debug)]
pub struct TokenStore {
    path: PathBuf,
    unsaved: Option<String>,
    file_trusted: bool,
}

impl TokenStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            unsaved: None,
            file_trusted: true,
        }
    }

    /// The token for the next session; an unsaved one is written first, again.
    pub fn token(&mut self) -> Option<String> {
        if let Some(token) = &self.unsaved
            && crate::owner_only::write_atomically(&self.path, token.as_bytes()).is_ok()
        {
            self.unsaved = None;
            self.file_trusted = true;
        }
        self.held()
    }

    pub fn has_token(&self) -> bool {
        self.held().is_some()
    }

    fn held(&self) -> Option<String> {
        self.unsaved
            .clone()
            .or_else(|| self.file_trusted.then(|| read_token(&self.path)).flatten())
    }

    /// Applies `change`; whether a token is held afterwards. A failed write keeps the token in
    /// memory for this run.
    pub fn apply(&mut self, change: TokenChange) -> bool {
        match change {
            TokenChange::Keep => {}
            TokenChange::Store(token) => {
                match crate::owner_only::write_atomically(&self.path, token.as_bytes()) {
                    Ok(()) => {
                        self.unsaved = None;
                        self.file_trusted = true;
                    }
                    Err(error) => {
                        log::error!("cannot keep the paste permission: {error:#}");
                        self.unsaved = Some(token);
                        self.remove_file();
                    }
                }
            }
            TokenChange::Forget => {
                self.unsaved = None;
                self.remove_file();
            }
        }
        self.has_token()
    }

    fn remove_file(&mut self) {
        match std::fs::remove_file(&self.path) {
            Ok(()) => self.file_trusted = true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.file_trusted = true;
            }
            Err(error) => {
                log::warn!("cannot remove {}: {error}", self.path.display());
                self.file_trusted = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::BusSupport;
    use crate::owner_only::testing::{assert_mode, test_dir};
    use crate::{Capabilities, Capability};

    /// A queue whose starts are recorded in place of a thread.
    #[derive(Default)]
    struct Starts {
        queue: JobQueue<&'static str, u32>,
        started: Vec<(&'static str, mpsc::Receiver<u32>)>,
    }

    impl Starts {
        fn send(&mut self, job: u32, offered: bool) -> Result<(), (u32, Unqueued)> {
            let started = &mut self.started;
            self.queue.send(job, offered, |with, queued| {
                started.push((with, queued));
            })
        }

        /// What each started thread was started with and has queued.
        fn served(&self) -> Vec<(&'static str, Vec<u32>)> {
            self.started
                .iter()
                .map(|(with, queued)| (*with, queued.try_iter().collect()))
                .collect()
        }
    }

    #[test]
    fn an_offer_made_after_the_start_starts_the_paste_thread_once_at_the_next_paste() {
        let at_start = Capabilities::ALL.with(Capability::SyntheticPaste, Support::Absent);
        let mut starts = Starts::default();
        starts.queue.prepare("app");
        let offered = at_start.synthetic_paste.usable();
        assert_eq!(starts.send(1, offered), Err((1, Unqueued::Absent)));
        assert_eq!(starts.served(), [], "not offered yet");

        let late = BusSupport {
            paste: Support::Available,
            ..BusSupport::NONE
        }
        .apply(at_start);
        let offered = late.synthetic_paste.usable();
        assert_eq!(starts.send(2, offered), Ok(()));
        assert_eq!(starts.send(3, offered), Ok(()));
        assert_eq!(starts.served(), [("app", vec![2, 3])], "one thread");
    }

    #[test]
    fn the_paste_thread_starts_at_the_first_paste_and_only_once() {
        let mut starts = Starts::default();
        starts.queue.prepare("first");
        starts.queue.prepare("second");
        assert_eq!(starts.served(), [], "no thread before a job");
        assert_eq!(starts.send(1, true), Ok(()));
        starts.queue.prepare("third");
        assert_eq!(starts.send(2, true), Ok(()));
        assert_eq!(starts.served(), [("first", vec![1, 2])]);
    }

    #[test]
    fn pastes_asked_at_the_same_time_start_one_thread() {
        let queue = JobQueue::new();
        queue.prepare(());
        let (started, starts) = mpsc::channel();
        let together = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for job in 0..8 {
                let (queue, together, started) = (&queue, &together, started.clone());
                scope.spawn(move || {
                    together.wait();
                    let sent = queue.send(job, true, |(), queued| {
                        started.send(queued).expect("the test listens");
                    });
                    assert_eq!(sent, Ok(()));
                });
            }
        });
        let threads: Vec<mpsc::Receiver<i32>> = starts.try_iter().collect();
        assert_eq!(threads.len(), 1);
        let mut jobs: Vec<i32> = threads[0].try_iter().collect();
        jobs.sort_unstable();
        assert_eq!(jobs, (0..8).collect::<Vec<_>>(), "no job is lost");
    }

    #[test]
    fn without_an_offer_no_paste_thread_starts_and_each_paste_says_absent() {
        let mut starts = Starts::default();
        assert_eq!(starts.send(1, false), Err((1, Unqueued::Absent)));
        starts.queue.prepare("app");
        assert_eq!(starts.send(2, false), Err((2, Unqueued::Absent)));
        assert_eq!(starts.send(3, false), Err((3, Unqueued::Absent)));
        assert_eq!(starts.served(), []);
    }

    #[test]
    fn a_paste_thread_that_is_not_there_gives_the_job_back() {
        let mut starts = Starts::default();
        assert_eq!(
            starts.send(1, true),
            Err((1, Unqueued::Stopped)),
            "never prepared"
        );

        starts.queue.prepare("app");
        let failed = starts.queue.send(2, true, |_, queued| drop(queued));
        assert_eq!(failed, Err((2, Unqueued::Stopped)), "it could not start");
        assert_eq!(starts.send(3, true), Err((3, Unqueued::Stopped)));
        assert_eq!(starts.served(), [], "and is not started again");

        let mut ended = Starts::default();
        ended.queue.prepare("app");
        assert_eq!(ended.send(4, true), Ok(()));
        ended.started.clear();
        assert_eq!(ended.send(5, true), Err((5, Unqueued::Stopped)), "it ended");
    }

    #[test]
    fn pasting_needs_a_restoring_portal_with_a_keyboard_and_an_x_server() {
        let all = KEYBOARD | 2 | 4;
        let running = |version, device_types| PortalSeen::Running {
            version,
            device_types,
        };
        assert_eq!(
            paste_support(running(Some(2), Some(all)), true),
            Support::Available
        );
        assert_eq!(
            paste_support(running(Some(5), Some(KEYBOARD)), true),
            Support::Available
        );
        assert_eq!(
            paste_support(running(Some(1), Some(all)), true),
            Support::Absent,
            "version 1 cannot restore, so every paste would ask"
        );
        assert_eq!(
            paste_support(running(Some(0), Some(all)), true),
            Support::Absent
        );
        assert_eq!(
            paste_support(running(Some(2), Some(2 | 4)), true),
            Support::Absent,
            "pointer and touch only"
        );
        assert_eq!(
            paste_support(running(Some(2), Some(0)), true),
            Support::Absent
        );
        assert_eq!(paste_support(running(Some(2), None), true), Support::Absent);
        assert_eq!(
            paste_support(running(None, Some(all)), true),
            Support::Absent,
            "no interface"
        );
        assert_eq!(
            paste_support(running(Some(2), Some(all)), false),
            Support::Absent,
            "no X server to tell the focus and the layout"
        );
        assert_eq!(
            paste_support(PortalSeen::Startable, true),
            Support::Available,
            "not started yet at login: the paste thread checks it"
        );
        assert_eq!(paste_support(PortalSeen::Startable, false), Support::Absent);
        assert_eq!(paste_support(PortalSeen::Missing, true), Support::Absent);
    }

    #[test]
    fn the_paste_thread_checks_a_started_portal_the_same_way() {
        assert!(serves_paste(Some(RESTORE_VERSION), Some(KEYBOARD)));
        assert!(serves_paste(Some(u32::MAX), Some(u32::MAX)));
        assert!(!serves_paste(Some(RESTORE_VERSION - 1), Some(KEYBOARD)));
        assert!(!serves_paste(Some(RESTORE_VERSION), Some(!KEYBOARD)));
        assert!(!serves_paste(None, Some(KEYBOARD)));
        assert!(!serves_paste(Some(RESTORE_VERSION), None));
    }

    #[test]
    fn a_stored_token_is_the_permission_where_pasting_is_offered() {
        assert_eq!(permission(true, true), Permission::Granted);
        assert_eq!(
            permission(true, false),
            Permission::Missing { can_request: true }
        );
        assert_eq!(permission(false, true), Permission::NotNeeded);
        assert_eq!(permission(false, false), Permission::NotNeeded);
    }

    #[test]
    fn a_start_replaces_the_token_and_a_refusal_drops_it() {
        let started = |token: Option<&str>| Outcome::Started {
            token: token.map(str::to_string),
            keyboard: true,
        };
        assert_eq!(
            token_change(started(Some("abc-123"))),
            TokenChange::Store("abc-123".into())
        );
        assert_eq!(
            token_change(started(Some("  abc-123\n"))),
            TokenChange::Store("abc-123".into()),
            "stored trimmed"
        );
        assert_eq!(
            token_change(started(None)),
            TokenChange::Forget,
            "the old token is spent"
        );
        assert_eq!(
            token_change(started(Some("two words"))),
            TokenChange::Forget,
            "not a token"
        );
        assert_eq!(token_change(Outcome::Refused), TokenChange::Forget);
        assert_eq!(token_change(Outcome::Unreached), TokenChange::Keep);
    }

    #[test]
    fn a_session_without_the_keyboard_is_no_permission() {
        assert_eq!(
            token_change(Outcome::Started {
                token: Some("abc-123".into()),
                keyboard: false,
            }),
            TokenChange::Forget,
            "shared without \"Allow Remote Interaction\": its token restores a session that types nothing"
        );
        assert_eq!(
            token_change(Outcome::Started {
                token: None,
                keyboard: false,
            }),
            TokenChange::Forget
        );
    }

    #[test]
    fn the_limits_leave_room_for_a_quick_start_after_a_slow_close() {
        assert!(START_LIMIT >= Duration::from_millis(500));
        assert!(
            START_LIMIT < KEYS_LIMIT,
            "else the start limit never decides"
        );
        // An Enter asked 250 ms after its paste's answer, queued behind that paste's close of
        // 2.7 s, then started in 50 ms.
        let since_asked = Duration::from_millis(2700 + 50 - 250);
        assert!(since_asked <= KEYS_LIMIT);
    }

    #[test]
    fn the_keys_go_out_only_for_a_quick_start_soon_after_the_ask_with_the_keyboard() {
        let started = |keyboard| Outcome::Started {
            token: Some("t".into()),
            keyboard,
        };
        let ms = Duration::from_millis;
        let quick = ms(40);
        let dialog = "the portal answered too late, the focus may have moved";
        let queued = "the keys waited too long behind the previous paste";
        let due = |asked, created| keys_due(&started(true), asked, created);
        assert_eq!(due(quick, quick), Ok(()));
        assert_eq!(due(Duration::ZERO, Duration::ZERO), Ok(()));
        assert_eq!(due(START_LIMIT, START_LIMIT), Ok(()), "at the start limit");
        assert_eq!(due(KEYS_LIMIT, quick), Ok(()), "queued up to the limit");
        assert_eq!(due(KEYS_LIMIT, START_LIMIT), Ok(()), "both at their limits");
        assert_eq!(
            due(KEYS_LIMIT + ms(1), quick),
            Err(queued),
            "queue wait only"
        );
        assert_eq!(
            due(ms(10_000), quick),
            Err(queued),
            "behind another's dialog"
        );
        assert_eq!(due(START_LIMIT + ms(1), START_LIMIT + ms(1)), Err(dialog));
        assert_eq!(
            due(KEYS_LIMIT, START_LIMIT + ms(1)),
            Err(dialog),
            "dialog only"
        );
        assert_eq!(due(ms(20_000), ms(20_000)), Err(dialog), "both over");
        let none = Outcome::Started {
            token: None,
            keyboard: true,
        };
        assert_eq!(
            keys_due(&none, quick, quick),
            Ok(()),
            "no next token: still sent"
        );
        let late = START_LIMIT + ms(1);
        for (outcome, since) in [
            (started(false), quick),
            (started(false), late),
            (Outcome::Refused, quick),
            (Outcome::Unreached, Duration::ZERO),
        ] {
            assert!(
                keys_due(&outcome, since, since).is_err(),
                "{outcome:?} {since:?}"
            );
        }
    }

    #[test]
    fn an_enter_is_one_press_of_the_enter_code_without_ctrl() {
        assert_eq!(enter_keys(), [(ENTER, true), (ENTER, false)]);
        assert_ne!(ENTER, CTRL);
    }

    #[test]
    fn a_paste_holds_ctrl_around_the_v_key_in_one_mode() {
        assert_eq!(
            paste_keys(PasteKeys::Keycode(47)),
            [(29, true), (47, true), (47, false), (29, false)]
        );
        assert_eq!(paste_keys(PasteKeys::Keycode(52))[1], (52, true));
        assert_eq!(
            paste_keys(PasteKeys::Keysym),
            [(0xffe3, true), (0x76, true), (0x76, false), (0xffe3, false)]
        );
    }

    const V: u32 = 0x76;
    const UPPER_V: u32 = 0x56;
    const K: u32 = 0x6b;
    const UPPER_K: u32 = 0x4b;
    const CYRILLIC_EM: u32 = 0x6cd;
    const CYRILLIC_UPPER_EM: u32 = 0x6ed;
    const CYRILLIC_ZHE: u32 = 0x6d6;
    const CYRILLIC_UPPER_ZHE: u32 = 0x6f6;

    /// A core mapping from 8 with 4 keysyms per key; `keys` sets `(evdev, keysyms)`.
    fn mapping(keys: &[(u32, [u32; 4])]) -> Vec<u32> {
        let mut table = vec![0; 4 * 248];
        for (evdev, keysyms) in keys {
            let row = (*evdev as usize) * 4;
            table[row..row + 4].copy_from_slice(keysyms);
        }
        table
    }

    fn keys(table: &[u32]) -> PasteKeys {
        paste_keys_for(8, 4, table)
    }

    #[test]
    fn keysyms_when_every_layout_has_v() {
        let us = mapping(&[
            (47, [V, UPPER_V, V, UPPER_V]),
            (46, [0x63, 0x43, 0x63, 0x43]),
        ]);
        assert_eq!(keys(&us), PasteKeys::Keysym, "one group, repeated");
        let us_alone = mapping(&[(47, [V, UPPER_V, 0, 0])]);
        assert_eq!(
            keys(&us_alone),
            PasteKeys::Keysym,
            "one group, columns empty"
        );
        let dvorak = mapping(&[
            (52, [V, UPPER_V, V, UPPER_V]),
            (47, [K, UPPER_K, K, UPPER_K]),
        ]);
        assert_eq!(keys(&dvorak), PasteKeys::Keysym, "Dvorak moves the key");
        let us_dvorak = mapping(&[
            (47, [V, UPPER_V, K, UPPER_K]),
            (52, [0x2e, 0x3e, V, UPPER_V]),
        ]);
        assert_eq!(
            keys(&us_dvorak),
            PasteKeys::Keysym,
            "either group may be active"
        );
        let dvorak_us = mapping(&[
            (52, [V, UPPER_V, 0x2e, 0x3e]),
            (47, [K, UPPER_K, V, UPPER_V]),
        ]);
        assert_eq!(keys(&dvorak_us), PasteKeys::Keysym);
        let german = mapping(&[
            (47, [V, UPPER_V, V, UPPER_V]),
            (21, [0x7a, 0x5a, 0x7a, 0x5a]),
        ]);
        assert_eq!(keys(&german), PasteKeys::Keysym);
        let french = mapping(&[
            (47, [V, UPPER_V, V, UPPER_V]),
            (16, [0x61, 0x41, 0x61, 0x41]),
        ]);
        assert_eq!(keys(&french), PasteKeys::Keysym);
        let upper_only = mapping(&[(47, [UPPER_V, 0, 0, 0])]);
        assert_eq!(keys(&upper_only), PasteKeys::Keysym, "`V` alone counts");
    }

    #[test]
    fn keycodes_when_a_layout_lacks_v() {
        let ua = mapping(&[(47, [CYRILLIC_EM, CYRILLIC_UPPER_EM, 0, 0])]);
        assert_eq!(keys(&ua), PasteKeys::Keycode(V_FALLBACK), "no group has it");
        let ua_repeated = mapping(&[(
            47,
            [
                CYRILLIC_EM,
                CYRILLIC_UPPER_EM,
                CYRILLIC_EM,
                CYRILLIC_UPPER_EM,
            ],
        )]);
        assert_eq!(keys(&ua_repeated), PasteKeys::Keycode(V_FALLBACK));
        let ua_us = mapping(&[(47, [CYRILLIC_EM, CYRILLIC_UPPER_EM, V, UPPER_V])]);
        assert_eq!(
            keys(&ua_us),
            PasteKeys::Keycode(47),
            "from the second group"
        );
        let us_ua = mapping(&[(47, [V, UPPER_V, CYRILLIC_EM, CYRILLIC_UPPER_EM])]);
        assert_eq!(keys(&us_ua), PasteKeys::Keycode(47), "from the first group");
        let ua_dvorak = mapping(&[
            (47, [CYRILLIC_EM, CYRILLIC_UPPER_EM, K, UPPER_K]),
            (52, [CYRILLIC_ZHE, CYRILLIC_UPPER_ZHE, V, UPPER_V]),
        ]);
        assert_eq!(keys(&ua_dvorak), PasteKeys::Keycode(52));
        let dvorak_ua = mapping(&[
            (52, [V, UPPER_V, CYRILLIC_ZHE, CYRILLIC_UPPER_ZHE]),
            (47, [K, UPPER_K, CYRILLIC_EM, CYRILLIC_UPPER_EM]),
        ]);
        assert_eq!(keys(&dvorak_ua), PasteKeys::Keycode(52));
        let one_key_second =
            mapping(&[(47, [V, UPPER_V, 0, 0]), (30, [0x61, 0x41, CYRILLIC_EM, 0])]);
        assert_eq!(
            keys(&one_key_second),
            PasteKeys::Keycode(47),
            "one key filled is enough for the second group to exist"
        );
    }

    #[test]
    fn an_odd_mapping_gives_the_us_key() {
        assert_eq!(
            paste_keys_for(8, 4, &[]),
            PasteKeys::Keycode(V_FALLBACK),
            "empty"
        );
        assert_eq!(
            paste_keys_for(8, 4, &[0; 16]),
            PasteKeys::Keycode(V_FALLBACK),
            "all empty"
        );
        assert_eq!(
            paste_keys_for(8, 0, &[V]),
            PasteKeys::Keycode(V_FALLBACK),
            "no keysyms per key"
        );
        assert_eq!(
            paste_keys_for(8, 1, &[0, V]),
            PasteKeys::Keysym,
            "one keysym per key: one group"
        );
        assert_eq!(
            paste_keys_for(8, 2, &[CYRILLIC_EM, 0, 0, V]),
            PasteKeys::Keysym,
            "two per key: one group with `V` at level 2"
        );
        assert_eq!(
            paste_keys_for(0, 3, &[CYRILLIC_EM, 0, V]),
            PasteKeys::Keycode(V_FALLBACK),
            "below the evdev offset"
        );
        assert_eq!(
            paste_keys_for(8, 4, &[0, 0, 0, 0, CYRILLIC_EM, 0, V]),
            PasteKeys::Keycode(1),
            "a short last row"
        );
        assert_eq!(
            paste_keys_for(8, 7, &[CYRILLIC_EM, 0, 0, 0, V, 0, 0]),
            PasteKeys::Keycode(V_FALLBACK),
            "a third level is no group"
        );
        assert_eq!(
            paste_keys_for(255, 4, &[0, 0, 0, 0, CYRILLIC_EM, 0, V, 0]),
            PasteKeys::Keycode(248),
            "the highest key code"
        );
    }

    #[test]
    fn a_token_is_one_printable_word() {
        assert_eq!(
            parse_token("6f1c0b2e-5d4a-4c33-9b1f-0a2b3c4d5e6f\n").as_deref(),
            Some("6f1c0b2e-5d4a-4c33-9b1f-0a2b3c4d5e6f")
        );
        assert_eq!(parse_token(""), None);
        assert_eq!(parse_token(" \n"), None);
        assert_eq!(parse_token("a b"), None);
        assert_eq!(parse_token("tok\u{0}en"), None);
        assert_eq!(parse_token("tökén"), None);
        assert_eq!(
            parse_token(&"a".repeat(TOKEN_MAX)).map(|t| t.len()),
            Some(TOKEN_MAX)
        );
        assert_eq!(parse_token(&"a".repeat(TOKEN_MAX + 1)), None);
    }

    #[test]
    fn the_token_lives_in_the_state_folder() {
        assert_eq!(
            token_path(Path::new("/state/toolcrab")),
            Path::new("/state/toolcrab/paste/restore-token")
        );
    }

    #[test]
    fn a_stored_token_is_read_back_replaced_and_forgotten() {
        let dir = test_dir("paste-store");
        let path = token_path(&dir);
        let mut store = TokenStore::new(path.clone());
        assert_eq!(store.token(), None, "none yet");
        assert!(!store.apply(TokenChange::Keep));
        assert!(store.apply(TokenChange::Store("first".into())));
        assert_eq!(read_token(&path).as_deref(), Some("first"));
        assert_mode(&path, 0o600);
        assert_mode(path.parent().unwrap(), 0o700);
        assert!(store.apply(TokenChange::Store("second".into())));
        assert_eq!(store.token().as_deref(), Some("second"), "replaced");
        assert!(store.apply(TokenChange::Keep));
        assert!(!store.apply(TokenChange::Forget));
        assert_eq!(read_token(&path), None);
        assert!(
            !store.apply(TokenChange::Forget),
            "forgetting twice is fine"
        );
        std::fs::write(&path, "not a token").unwrap();
        assert_eq!(store.token(), None, "a damaged file is no token");
        assert!(!store.apply(TokenChange::Keep));
    }

    #[test]
    fn a_token_that_cannot_be_written_is_kept_in_memory_and_written_later() {
        let dir = test_dir("paste-unwritable");
        let path = token_path(&dir);
        let mut store = TokenStore::new(path.clone());
        assert!(store.apply(TokenChange::Store("spent".into())));
        let blocker = crate::owner_only::temp_path(&path);
        std::fs::create_dir(&blocker).unwrap();
        assert!(store.apply(TokenChange::Store("next".into())));
        assert_eq!(
            read_token(&path),
            None,
            "the spent token is not left behind"
        );
        assert_eq!(store.token().as_deref(), Some("next"), "still pastes");
        assert!(store.has_token());
        std::fs::remove_dir(&blocker).unwrap();
        assert_eq!(store.token().as_deref(), Some("next"));
        assert_eq!(
            read_token(&path).as_deref(),
            Some("next"),
            "written on the next job"
        );
        assert!(!store.apply(TokenChange::Forget));
        assert_eq!(store.token(), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_spent_token_that_cannot_be_removed_is_never_sent() {
        use std::os::unix::fs::PermissionsExt;
        let dir = test_dir("paste-locked");
        let path = token_path(&dir);
        let folder = path.parent().unwrap().to_path_buf();
        let mut store = TokenStore::new(path.clone());
        assert!(store.apply(TokenChange::Store("spent".into())));
        let lock = |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode));
        lock(0o500).unwrap();
        let probe = folder.join("probe");
        if std::fs::File::create(&probe).is_ok() {
            // The super-user ignores the folder's mode: nothing here can fail.
            let _ = std::fs::remove_file(&probe);
            lock(0o700).unwrap();
            return;
        }
        assert!(store.apply(TokenChange::Store("next".into())));
        assert_eq!(
            read_token(&path).as_deref(),
            Some("spent"),
            "could not be replaced"
        );
        assert_eq!(
            store.token().as_deref(),
            Some("next"),
            "the new one, from memory"
        );
        assert!(!store.apply(TokenChange::Forget));
        assert_eq!(read_token(&path).as_deref(), Some("spent"), "still on disk");
        assert_eq!(store.token(), None, "but never sent again");
        assert!(!store.has_token());
        lock(0o700).unwrap();
        assert!(!store.apply(TokenChange::Forget));
        assert_eq!(read_token(&path), None, "removed once it can be");
    }
}
