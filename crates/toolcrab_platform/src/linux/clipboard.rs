//! The X11 CLIPBOARD selection, also under XWayland (mutter bridges Wayland copies to it). One
//! watcher thread per process counts owner changes through XFIXES, and opens its connection again
//! after it breaks or fails to open; each read asks the owner on
//! its own short connection, bounded by `READ_TIMEOUT`. A write hands its offer to one owner
//! thread, which holds the CLIPBOARD with a hidden window on its own connection and serves it.
//! The rules live in `selection.rs`; which app made a copy, in `source.rs`. The owner watch and
//! the reader serve the PRIMARY selection too (`primary.rs`).

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, ensure};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::errors::ConnectionError;
use x11rb::protocol::Event;
use x11rb::protocol::res::{ClientIdMask, ClientIdSpec, ConnectionExt as _};
use x11rb::protocol::xfixes::{self, ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask,
    GetPropertyReply, PropMode, Property, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent,
    SelectionRequestEvent, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT, CURRENT_TIME};

use super::restart::{self, Backoff};
use super::selection::{
    self, Burst, Chunk, HTML, KINDS, LastRead, MAX_FILE_LIST_BYTES, MAX_IMAGE_BYTES,
    MAX_TARGETS_BYTES, MAX_TEXT_BYTES, OWN_TARGETS, Outgoing, OwnOffer, PNG, RTF, Reply, Reread,
    TEXT, TRANSFER_SLOTS, Transfer,
};
use super::source::{self, Own, SourceLookups};
use crate::pasteboard_kind::{MAX_RICH_BYTES, RawPasteboard, read_offer};
use crate::{
    AppId, Pasteboard, PasteboardContent, PasteboardRead, PasteboardUntouched, Pid, RichText,
    Unsupported,
};

/// How long the capability probe waits for the X server.
pub(super) const PROBE_TIMEOUT: Duration = Duration::from_millis(500);
/// The longest one read takes, every transfer included.
const READ_TIMEOUT: Duration = Duration::from_secs(3);
const RETRY_PAUSE: Duration = Duration::from_millis(150);
const POLL_PAUSE: Duration = Duration::from_millis(5);
/// The longest a write waits for the X server to confirm the ownership.
const CLAIM_TIMEOUT: Duration = Duration::from_secs(2);

/// Owner changes seen, a burst counted once; shared by every `X11Clipboard`.
static CHANGES: AtomicI64 = AtomicI64::new(0);
/// Held around an own claim with its count, and around a burst's settling with its count, so a
/// burst never counts once an own write has overwritten it.
static COUNTING: Mutex<()> = Mutex::new(());
/// Every owner change, counted at once: a read checks it did not span one.
static OWNER_EVENTS: AtomicU64 = AtomicU64::new(0);
/// Another app's owner change is seen and its burst not settled yet, so `CHANGES` lags it.
static BURST_OPEN: AtomicBool = AtomicBool::new(false);
static WATCHER: OnceLock<Result<(), String>> = OnceLock::new();
/// The watch's connection is open; while it is not, a copy can go uncounted.
static WATCHING: AtomicBool = AtomicBool::new(false);
/// The last kept read, which decides what a clipboard manager's restore of it reads as.
static LAST_READ: Mutex<LastRead> = Mutex::new(LastRead::Unknown);
static OWNER: OnceLock<Result<Owner, String>> = OnceLock::new();
/// The owner thread's window, 0 while there is none: the watcher skips its owner changes.
static OWN_WINDOW: AtomicU32 = AtomicU32::new(0);
/// The owner thread's last claim offers nothing (a `clear`).
static OWN_EMPTY: AtomicBool = AtomicBool::new(false);

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        CLIPBOARD,
        TARGETS,
        TIMESTAMP,
        INCR,
        _NET_ACTIVE_WINDOW,
        _NET_SUPPORTING_WM_CHECK,
        _NET_WM_PID,
        _TOOLCRAB_OWNER_TIME,
        _TOOLCRAB_SEL_0,
        _TOOLCRAB_SEL_1,
        _TOOLCRAB_SEL_2,
        _TOOLCRAB_SEL_3,
        _TOOLCRAB_SEL_4,
        _TOOLCRAB_SEL_5,
        _TOOLCRAB_SEL_6,
        _TOOLCRAB_SEL_7,
    }
}

/// Whether the X server has XFIXES, which the watcher needs.
pub(super) fn has_xfixes() -> bool {
    let check = || -> Result<bool> {
        let (conn, _) = x11rb::connect(None)?;
        if conn
            .extension_information(xfixes::X11_EXTENSION_NAME)?
            .is_none()
        {
            return Ok(false);
        }
        conn.xfixes_query_version(5, 0)?.reply()?;
        Ok(true)
    };
    check().unwrap_or(false)
}

/// The clipboard, its watcher started at the first call; a watcher that cannot open its
/// connection yet keeps trying in the background, `change_pending` true meanwhile.
pub(crate) fn system_pasteboard() -> Result<Box<dyn Pasteboard>> {
    if !crate::capabilities().pasteboard_watch.usable() {
        return Err(Unsupported("the pasteboard").into());
    }
    WATCHER
        .get_or_init(|| start_watcher().map_err(|error| format!("{error:#}")))
        .clone()
        .map_err(anyhow::Error::msg)
        .context("the clipboard watch")?;
    Ok(Box::new(X11Clipboard))
}

struct X11Clipboard;

impl Pasteboard for X11Clipboard {
    fn change_count(&self) -> i64 {
        CHANGES.load(Ordering::SeqCst)
    }

    fn change_pending(&self) -> bool {
        BURST_OPEN.load(Ordering::SeqCst) || !WATCHING.load(Ordering::SeqCst)
    }

    // `convert_selection` asks at CURRENT_TIME, so a copy landing mid-read answers the rest of
    // it, and `CHANGES` moves only once that copy's burst settles.
    fn read(&self) -> Result<PasteboardRead> {
        self.read_within(READ_TIMEOUT)
    }

    fn read_within(&self, limit: Duration) -> Result<PasteboardRead> {
        let deadline = Instant::now() + limit.min(READ_TIMEOUT);
        let last = last_read().clone();
        let mut rereads = 0;
        loop {
            let before = OWNER_EVENTS.load(Ordering::SeqCst);
            let (targets, read) = read_once(&last, deadline)?;
            let after = OWNER_EVENTS.load(Ordering::SeqCst);
            match selection::reread(before, after, rereads, Instant::now() >= deadline) {
                Reread::Keep => {
                    last_read().update(&targets, &read);
                    return Ok(read);
                }
                Reread::Again => rereads += 1,
                Reread::GiveUp => return Ok(PasteboardRead::Empty),
            }
        }
    }

    fn is_empty(&self) -> bool {
        let owner = || -> Result<Window> {
            let (conn, _) = x11rb::connect(None).context("no X11 display")?;
            let clipboard = conn.intern_atom(false, b"CLIPBOARD")?.reply()?.atom;
            Ok(conn.get_selection_owner(clipboard)?.reply()?.owner)
        };
        owner().is_ok_and(|owner| {
            let own = OWN_WINDOW.load(Ordering::SeqCst);
            selection::holds_nothing(owner, own, OWN_EMPTY.load(Ordering::SeqCst))
        })
    }

    fn write(&self, content: &PasteboardContent, rich: &RichText, concealed: bool) -> Result<()> {
        OWNER
            .get_or_init(|| Owner::start().map_err(|error| format!("{error:#}")))
            .as_ref()
            .map_err(|error| anyhow!("{error}"))
            .context("the clipboard owner")
            .and_then(|owner| owner.claim(OwnOffer::new(content, rich, concealed)))
            // `CHANGES` counts an own claim only once it succeeded.
            .context(PasteboardUntouched)
    }

    // X11 has no empty CLIPBOARD to take: owning it with nothing on offer reads as empty, and
    // `is_empty` tells it from a copy Toolcrab cannot read.
    fn clear(&self) -> Result<()> {
        OWNER
            .get_or_init(|| Owner::start().map_err(|error| format!("{error:#}")))
            .as_ref()
            .map_err(|error| anyhow!("{error}"))
            .context("the clipboard owner")?
            .claim(OwnOffer::default())
    }
}

fn last_read() -> MutexGuard<'static, LastRead> {
    lock(&LAST_READ)
}

/// One read on its own connection, with the targets it was offered; closing the connection
/// destroys the window and every transfer property left on it.
fn read_once(last: &LastRead, deadline: Instant) -> Result<(Vec<String>, PasteboardRead)> {
    let reader = Reader::new(b"CLIPBOARD", deadline)?;
    let targets = reader.targets();
    let read = last.read(&targets, || {
        let (types, files) = selection::file_offer(targets.clone(), |kind| {
            reader.fetch(kind, MAX_FILE_LIST_BYTES)
        });
        let offer = Offer {
            reader: &reader,
            types: &types,
            files,
        };
        read_offer(&types, &KINDS, &offer)
    })?;
    Ok((targets, read))
}

/// A connection whose hidden window XFIXES tells about the `changes` of the selection `name`'s
/// owner, with that selection's atom, the window and the root.
pub(super) fn owner_watch(
    name: &[u8],
    changes: SelectionEventMask,
) -> Result<(RustConnection, Atom, Window, Window)> {
    let (conn, number) = x11rb::connect(None).context("no X11 display")?;
    let root = conn.setup().roots[number].root;
    conn.xfixes_query_version(5, 0)?.reply()?;
    let selection = conn.intern_atom(false, name)?.reply()?.atom;
    let window = hidden_window(&conn, root, EventMask::NO_EVENT)?;
    conn.xfixes_select_selection_input(window, selection, changes)?
        .check()?;
    Ok((conn, selection, window, root))
}

/// The next event of an owner watch: blocks while `burst` is not open, else returns `None`
/// after at most a short pause so the burst can settle.
pub(super) fn next_event(
    conn: &RustConnection,
    burst: &Burst,
) -> Result<Option<Event>, ConnectionError> {
    match burst.wait(Instant::now()) {
        None => conn.wait_for_event().map(Some),
        Some(left) => conn.poll_for_event().inspect(|event| {
            if event.is_none() {
                std::thread::sleep(left.min(POLL_PAUSE));
            }
        }),
    }
}

/// Opens the watch's first connection here, so the first count already sees every copy, and
/// leaves the rest to the watch thread.
fn start_watcher() -> Result<()> {
    let first = open_watch(false);
    std::thread::Builder::new()
        .name("clipboard watch".into())
        .spawn(move || {
            restart::keep_alive(
                Backoff::SERVER,
                first,
                || open_watch(true),
                |(conn, clipboard)| watch(&conn, clipboard),
                |pause| {
                    std::thread::sleep(pause);
                    true
                },
            );
        })?;
    Ok(())
}

/// The watch's connection, `None` when it cannot open. `again`: a copy may have been made while
/// there was none, so the open counts one change and the next poll reads the clipboard.
fn open_watch(again: bool) -> Option<(RustConnection, Atom)> {
    let changes = SelectionEventMask::SET_SELECTION_OWNER
        | SelectionEventMask::SELECTION_WINDOW_DESTROY
        | SelectionEventMask::SELECTION_CLIENT_CLOSE;
    let (conn, clipboard, _, _) = owner_watch(b"CLIPBOARD", changes)
        .inspect_err(|error| log::warn!("the clipboard watch cannot start: {error:#}"))
        .ok()?;
    // Targets only, never data: a password copied before the start keeps its put-back concealed.
    let targets = Reader::new(b"CLIPBOARD", Instant::now() + PROBE_TIMEOUT)
        .ok()
        .and_then(|reader| reader.target_names());
    *last_read() = LastRead::at_start(targets.as_deref());
    if again {
        let _counting = lock(&COUNTING);
        OWNER_EVENTS.fetch_add(1, Ordering::SeqCst);
        CHANGES.fetch_add(1, Ordering::SeqCst);
        log::info!("the clipboard watch started again");
    }
    WATCHING.store(true, Ordering::SeqCst);
    Some((conn, clipboard))
}

/// Counts the owner changes until the connection breaks: blocked while no burst is open.
fn watch(conn: &RustConnection, clipboard: Atom) {
    let mut burst = Burst::default();
    loop {
        match next_event(conn, &burst) {
            Ok(Some(Event::XfixesSelectionNotify(notify))) => {
                if selection::is_own_owner(notify.owner, OWN_WINDOW.load(Ordering::SeqCst)) {
                    burst.own_claim();
                } else {
                    OWNER_EVENTS.fetch_add(1, Ordering::SeqCst);
                    burst.owner_changed(Instant::now());
                }
            }
            Ok(_) => {}
            Err(error) => {
                log::error!("the clipboard watch stopped: {error}");
                WATCHING.store(false, Ordering::SeqCst);
                BURST_OPEN.store(false, Ordering::SeqCst);
                return;
            }
        }
        let _counting = lock(&COUNTING);
        let own_holds = || {
            let owner = conn
                .get_selection_owner(clipboard)
                .ok()?
                .reply()
                .ok()?
                .owner;
            Some(selection::is_own_owner(
                owner,
                OWN_WINDOW.load(Ordering::SeqCst),
            ))
        };
        // A failed ask counts the burst; the broken connection then stops the watch.
        if burst.settled(Instant::now(), || own_holds() == Some(true)) {
            CHANGES.fetch_add(1, Ordering::SeqCst);
        }
        BURST_OPEN.store(burst.is_open(), Ordering::SeqCst);
    }
}

fn hidden_window(conn: &RustConnection, root: Window, events: EventMask) -> Result<Window> {
    let window = conn.generate_id()?;
    let aux = CreateWindowAux::new()
        .override_redirect(1)
        .event_mask(events);
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        window,
        root,
        -100,
        -100,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        COPY_FROM_PARENT,
        &aux,
    )?;
    Ok(window)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A write waiting for the owner thread: what to offer, and where the outcome goes.
struct Claim {
    /// The number of its stamp ask: it binds only the stamp notify with the same number.
    generation: u64,
    offer: OwnOffer,
    done: mpsc::SyncSender<Result<(), String>>,
}

/// What `write` holds of the owner thread, which lives for the process.
struct Owner {
    conn: Arc<RustConnection>,
    window: Window,
    stamp: Atom,
    pending: Arc<Mutex<Option<Claim>>>,
    /// One write at a time; the stamp asks sent so far.
    writes: Mutex<u64>,
}

impl Owner {
    /// Opens the owner's connection and window and starts its thread.
    fn start() -> Result<Self> {
        let (conn, number) = x11rb::connect(None).context("no X11 display")?;
        let root = conn.setup().roots[number].root;
        let atoms = Atoms::new(&conn)?.reply()?;
        let mut names = HashMap::from([
            (atoms.TARGETS, selection::TARGETS),
            (atoms.TIMESTAMP, selection::TIMESTAMP),
        ]);
        let cookies = OWN_TARGETS.map(|name| conn.intern_atom(false, name.as_bytes()));
        for (name, cookie) in OWN_TARGETS.into_iter().zip(cookies) {
            names.insert(cookie?.reply()?.atom, name);
        }
        let window = hidden_window(&conn, root, EventMask::PROPERTY_CHANGE)?;
        conn.flush()?;
        let chunk = selection::incr_chunk(conn.maximum_request_bytes());
        let conn = Arc::new(conn);
        let pending = Arc::new(Mutex::new(None));
        let serving = Serving {
            conn: conn.clone(),
            window,
            atoms,
            by_name: names.iter().map(|(&atom, &name)| (name, atom)).collect(),
            names,
            chunk,
            offer: None,
            claimed: 0,
            transfers: HashMap::new(),
            pending: pending.clone(),
            notifies: 0,
        };
        OWN_WINDOW.store(window, Ordering::SeqCst);
        std::thread::Builder::new()
            .name("toolcrab-clipboard-owner".into())
            .spawn(move || serving.serve())?;
        Ok(Self {
            conn,
            window,
            stamp: atoms._TOOLCRAB_OWNER_TIME,
            pending,
            writes: Mutex::new(0),
        })
    }

    /// Takes the CLIPBOARD for `offer`; back once the server confirmed it, the change counted.
    fn claim(&self, offer: OwnOffer) -> Result<()> {
        let mut asks = lock(&self.writes);
        let (done, outcome) = mpsc::sync_channel(1);
        let generation = *asks + 1;
        *lock(&self.pending) = Some(Claim {
            generation,
            offer,
            done,
        });
        // Before the claim: a read that spans it is done again.
        OWNER_EVENTS.fetch_add(1, Ordering::SeqCst);
        if let Err(error) = self.ask_for_time() {
            lock(&self.pending).take();
            return Err(error);
        }
        *asks = generation;
        let outcome = match outcome.recv_timeout(CLAIM_TIMEOUT) {
            Ok(outcome) => outcome,
            Err(_) if lock(&self.pending).take().is_some() => {
                return Err(anyhow!(
                    "the X server did not confirm the clipboard in time"
                ));
            }
            // The owner thread took the claim: it answers after one round trip.
            Err(_) => outcome
                .recv()
                .map_err(|_| "the clipboard owner stopped".to_owned())
                .and_then(|outcome| outcome),
        };
        outcome.map_err(anyhow::Error::msg)
    }

    /// ICCCM: the notify of an empty append carries the server time to claim at.
    fn ask_for_time(&self) -> Result<()> {
        self.conn.change_property8(
            PropMode::APPEND,
            self.window,
            self.stamp,
            AtomEnum::STRING,
            &[],
        )?;
        self.conn.flush()?;
        Ok(())
    }
}

/// The owner thread: holds the offer and answers the requests for it.
struct Serving {
    conn: Arc<RustConnection>,
    window: Window,
    atoms: Atoms,
    /// The names of `OWN_TARGETS`, `TARGETS` and `TIMESTAMP` by atom, and back.
    names: HashMap<Atom, &'static str>,
    by_name: HashMap<&'static str, Atom>,
    chunk: usize,
    offer: Option<OwnOffer>,
    /// The server time the current ownership was taken at.
    claimed: u32,
    /// INCR transfers by requestor window and property, with the type of their chunks.
    transfers: HashMap<(Window, Atom), (Outgoing, Atom)>,
    pending: Arc<Mutex<Option<Claim>>>,
    /// The stamp notifies seen: the server answers the asks in order.
    notifies: u64,
}

impl Serving {
    /// Serves until the connection breaks: blocked while no INCR transfer runs.
    fn serve(mut self) {
        loop {
            let now = Instant::now();
            let expired: Vec<_> = self
                .transfers
                .iter()
                .filter(|(_, (outgoing, _))| outgoing.expired(now))
                .map(|(&key, _)| key)
                .collect();
            for key in expired {
                self.finish(key);
            }
            let event = if self.transfers.is_empty() {
                self.conn.wait_for_event().map(Some)
            } else {
                self.conn.poll_for_event().inspect(|event| {
                    if event.is_none() {
                        std::thread::sleep(POLL_PAUSE);
                    }
                })
            };
            let handled = event.and_then(|event| match event {
                Some(event) => self.handle(event),
                None => Ok(()),
            });
            if let Err(error) = handled {
                OWN_WINDOW.store(0, Ordering::SeqCst);
                log::error!("the clipboard owner stopped: {error}");
                return;
            }
        }
    }

    fn handle(&mut self, event: Event) -> Result<(), ConnectionError> {
        match event {
            Event::PropertyNotify(notify)
                if notify.window == self.window
                    && notify.atom == self.atoms._TOOLCRAB_OWNER_TIME =>
            {
                self.take_claim(notify.time);
            }
            Event::PropertyNotify(notify) if notify.state == Property::DELETE => {
                self.send_chunk((notify.window, notify.atom))?;
            }
            Event::SelectionRequest(request) => self.answer(&request)?,
            Event::SelectionClear(clear) if clear.selection == self.atoms.CLIPBOARD => {
                let owner = || {
                    (self.conn.get_selection_owner(clear.selection).ok())
                        .and_then(|cookie| cookie.reply().ok())
                        .map_or(x11rb::NONE, |reply| reply.owner)
                };
                if selection::clear_drops_offer(clear.time, self.claimed, self.window, owner) {
                    self.offer = None;
                }
            }
            Event::DestroyNotify(destroyed) => {
                self.transfers
                    .retain(|&(window, _), _| window != destroyed.window);
            }
            _ => {}
        }
        self.conn.flush()
    }

    fn take_claim(&mut self, time: u32) {
        self.notifies += 1;
        let generation = self.notifies;
        let Some(claim) = lock(&self.pending).take_if(|claim| claim.generation == generation)
        else {
            return;
        };
        let outcome = {
            let _counting = lock(&COUNTING);
            let outcome = self.own(time);
            if outcome.is_ok() {
                OWN_EMPTY.store(claim.offer.is_empty(), Ordering::SeqCst);
                CHANGES.fetch_add(1, Ordering::SeqCst);
            }
            outcome
        };
        if outcome.is_ok() {
            self.offer = Some(claim.offer);
            self.claimed = time;
        }
        // The writer may have stopped waiting.
        let _ = claim
            .done
            .send(outcome.map_err(|error| format!("{error:#}")));
    }

    fn own(&self, time: u32) -> Result<()> {
        let clipboard = self.atoms.CLIPBOARD;
        self.conn
            .set_selection_owner(self.window, clipboard, time)?;
        let owner = self.conn.get_selection_owner(clipboard)?.reply()?.owner;
        ensure!(owner == self.window, "another app took the clipboard first");
        Ok(())
    }

    fn atom(&self, name: &str) -> Atom {
        self.by_name.get(name).copied().unwrap_or(x11rb::NONE)
    }

    /// Answers one request and notifies its requestor (ICCCM 2.2).
    fn answer(&mut self, request: &SelectionRequestEvent) -> Result<(), ConnectionError> {
        let window = request.requestor;
        // An obsolete requestor names no property: the target names it then.
        let property = if request.property == x11rb::NONE {
            request.target
        } else {
            request.property
        };
        let offer = self
            .offer
            .as_ref()
            .filter(|_| request.selection == self.atoms.CLIPBOARD);
        let target = self.names.get(&request.target).copied();
        let conn = &*self.conn;
        let answered = match selection::reply(offer, target, self.chunk) {
            Reply::Targets => {
                let targets: Vec<Atom> = offer
                    .into_iter()
                    .flat_map(OwnOffer::targets)
                    .map(|name| self.atom(name))
                    .collect();
                conn.change_property32(
                    PropMode::REPLACE,
                    window,
                    property,
                    AtomEnum::ATOM,
                    &targets,
                )?;
                true
            }
            Reply::Timestamp => {
                let time = [self.claimed];
                conn.change_property32(
                    PropMode::REPLACE,
                    window,
                    property,
                    AtomEnum::INTEGER,
                    &time,
                )?;
                true
            }
            Reply::Whole(served) => {
                let kind = self.atom(served.kind);
                conn.change_property8(PropMode::REPLACE, window, property, kind, &served.data)?;
                true
            }
            Reply::Incremental(served) => {
                let kind = self.atom(served.kind);
                let outgoing = Outgoing::new(served.data.clone(), self.chunk, Instant::now());
                let events = EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY;
                let aux = ChangeWindowAttributesAux::new().event_mask(events);
                conn.change_window_attributes(window, &aux)?;
                let size = [u32::try_from(served.data.len()).unwrap_or(u32::MAX)];
                conn.change_property32(
                    PropMode::REPLACE,
                    window,
                    property,
                    self.atoms.INCR,
                    &size,
                )?;
                self.transfers.insert((window, property), (outgoing, kind));
                true
            }
            Reply::Refuse => false,
        };
        let notify = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: window,
            selection: request.selection,
            target: request.target,
            property: if answered { property } else { x11rb::NONE },
        };
        conn.send_event(false, window, EventMask::NO_EVENT, notify)?;
        Ok(())
    }

    /// The requestor took the last chunk: writes the next one.
    fn send_chunk(&mut self, key: (Window, Atom)) -> Result<(), ConnectionError> {
        let Some((outgoing, kind)) = self.transfers.get_mut(&key) else {
            return Ok(());
        };
        if let Some(chunk) = outgoing.next(Instant::now()) {
            self.conn
                .change_property8(PropMode::REPLACE, key.0, key.1, *kind, chunk)?;
        }
        if outgoing.ended() {
            self.finish(key);
        }
        Ok(())
    }

    /// Drops a transfer; its requestor's events are no longer asked once it has none left.
    fn finish(&mut self, key: (Window, Atom)) {
        self.transfers.remove(&key);
        if !self.transfers.keys().any(|&(window, _)| window == key.0) {
            let aux = ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT);
            // A requestor already gone answers with an error event, which is dropped.
            let _ = self.conn.change_window_attributes(key.0, &aux);
        }
    }
}

/// One read of a selection: its connection and requestor window; every wait ends at
/// `deadline`. Each fetch takes the next of `slots` as its transfer property.
pub(super) struct Reader {
    conn: RustConnection,
    root: Window,
    selection: Atom,
    /// The selection's owner when the read began (`NONE` when unknown).
    owner: Window,
    window: Window,
    atoms: Atoms,
    slots: [Atom; TRANSFER_SLOTS],
    fetches: Cell<usize>,
    deadline: Instant,
}

impl Reader {
    /// A read of the selection `name` (`CLIPBOARD`, `PRIMARY`).
    pub(super) fn new(name: &[u8], deadline: Instant) -> Result<Self> {
        let (conn, number) = x11rb::connect(None).context("no X11 display")?;
        let root = conn.setup().roots[number].root;
        let selection = conn.intern_atom(false, name)?;
        let atoms = Atoms::new(&conn)?.reply()?;
        let selection = selection.reply()?.atom;
        let window = hidden_window(&conn, root, EventMask::PROPERTY_CHANGE)?;
        let owner = conn.get_selection_owner(selection)?.reply()?.owner;
        let slots = [
            atoms._TOOLCRAB_SEL_0,
            atoms._TOOLCRAB_SEL_1,
            atoms._TOOLCRAB_SEL_2,
            atoms._TOOLCRAB_SEL_3,
            atoms._TOOLCRAB_SEL_4,
            atoms._TOOLCRAB_SEL_5,
            atoms._TOOLCRAB_SEL_6,
            atoms._TOOLCRAB_SEL_7,
        ];
        Ok(Self {
            conn,
            root,
            selection,
            owner,
            window,
            atoms,
            slots,
            fetches: Cell::new(0),
            deadline,
        })
    }

    /// The transfer property of the next fetch.
    fn next_property(&self) -> Atom {
        let fetch = self.fetches.replace(self.fetches.get() + 1);
        self.slots[selection::transfer_slot(fetch)]
    }

    /// The offered target names, asked once more when the first answer is empty or refused.
    pub(super) fn targets(&self) -> Vec<String> {
        let mut targets = self.target_names();
        if selection::retry_targets(targets.as_deref()) {
            std::thread::sleep(RETRY_PAUSE);
            targets = self.target_names();
        }
        targets.unwrap_or_default()
    }

    fn target_names(&self) -> Option<Vec<String>> {
        let reply = self.convert(self.atoms.TARGETS, self.next_property(), MAX_TARGETS_BYTES)?;
        let atoms: Vec<Atom> = reply.value32()?.collect();
        let cookies: Vec<_> = atoms
            .iter()
            .filter_map(|&atom| self.conn.get_atom_name(atom).ok())
            .collect();
        Some(
            cookies
                .into_iter()
                .filter_map(|cookie| cookie.reply().ok())
                .map(|reply| String::from_utf8_lossy(&reply.name).into_owned())
                .collect(),
        )
    }

    /// The bytes of `target`, at most `limit`; `None` when refused, too large or not in time.
    fn fetch(&self, target: &str, limit: usize) -> Option<Vec<u8>> {
        let atom = self
            .conn
            .intern_atom(false, target.as_bytes())
            .ok()?
            .reply()
            .ok()?
            .atom;
        let property = self.next_property();
        let reply = self.convert(atom, property, limit)?;
        if reply.type_ != self.atoms.INCR {
            return (reply.bytes_after == 0 && reply.value.len() <= limit).then_some(reply.value);
        }
        // Deleting the INCR property (done by `take`) asks the owner for the first chunk.
        let mut transfer = Transfer::new(limit);
        loop {
            self.wait_for(|event| {
                matches!(event, Event::PropertyNotify(notify)
                    if notify.window == self.window
                        && notify.atom == property
                        && notify.state == Property::NEW_VALUE)
            })?;
            let chunk = self.take(property, limit)?;
            if chunk.bytes_after > 0 {
                return None;
            }
            match transfer.push(&chunk.value) {
                Chunk::More => {}
                Chunk::Done(data) => return Some(data),
                Chunk::TooLarge => return None,
            }
        }
    }

    /// Asks the owner to convert to `target` into `property` and takes what it answers with.
    fn convert(&self, target: Atom, property: Atom, limit: usize) -> Option<GetPropertyReply> {
        self.conn
            .convert_selection(self.window, self.selection, target, property, CURRENT_TIME)
            .ok()?;
        self.conn.flush().ok()?;
        let Event::SelectionNotify(notify) = self.wait_for(|event| {
            matches!(event, Event::SelectionNotify(notify)
                if notify.requestor == self.window && notify.target == target)
        })?
        else {
            return None;
        };
        if notify.property == u32::from(AtomEnum::NONE) {
            return None;
        }
        self.take(property, limit)
    }

    /// Takes (and deletes) the transfer `property`, `limit` bytes and one word more, so a longer
    /// value shows in `bytes_after`.
    fn take(&self, property: Atom, limit: usize) -> Option<GetPropertyReply> {
        let words = u32::try_from(limit / 4 + 1).unwrap_or(u32::MAX);
        self.conn
            .get_property(true, self.window, property, AtomEnum::ANY, 0, words)
            .ok()?
            .reply()
            .ok()
    }

    /// The text of the first text target in `offered`; `None` when there is none or it is not
    /// read in time.
    pub(super) fn text(&self, offered: &[String]) -> Option<String> {
        let target = selection::first_offered(offered, &TEXT)?;
        let bytes = self.fetch(target, MAX_TEXT_BYTES)?;
        Some(selection::decode_text(target, bytes))
    }

    /// The app of the selection's owner when the read began (`source::source_app`); Toolcrab's
    /// own selection is named `own_app`.
    pub(super) fn source_app(&self, own_app: Option<&AppId>) -> Option<AppId> {
        let own = Own {
            window: OWN_WINDOW.load(Ordering::SeqCst),
            pid: Pid(std::process::id()),
            named: own_app,
        };
        let mask = self.conn.setup().resource_id_mask;
        source::source_app(self, self.owner, own, mask)
    }

    /// The first value of `window`'s 32-bit `property` of type `kind`.
    fn first_value(&self, window: Window, property: Atom, kind: AtomEnum) -> Option<u32> {
        let reply = self
            .conn
            .get_property(false, window, property, kind, 0, 1)
            .ok()?
            .reply()
            .ok()?;
        reply.value32()?.next()
    }

    /// The first event that `wanted` matches, the others dropped; `None` at the deadline.
    fn wait_for(&self, wanted: impl Fn(&Event) -> bool) -> Option<Event> {
        while Instant::now() < self.deadline {
            match self.conn.poll_for_event().ok()? {
                Some(event) if wanted(&event) => return Some(event),
                Some(_) => {}
                None => std::thread::sleep(POLL_PAUSE),
            }
        }
        None
    }
}

/// The fetches `read_offer` makes, each only for a target the owner offers.
struct Offer<'a> {
    reader: &'a Reader,
    types: &'a [String],
    files: Option<Vec<PathBuf>>,
}

impl Offer<'_> {
    fn first(&self, wanted: &[&str], limit: usize) -> Option<Vec<u8>> {
        let target = selection::first_offered(self.types, wanted)?;
        self.reader.fetch(target, limit)
    }
}

impl RawPasteboard for Offer<'_> {
    fn files(&self) -> Option<Vec<PathBuf>> {
        self.files.clone()
    }

    fn image_png(&self) -> Result<Option<Vec<u8>>> {
        Ok(self.first(&[PNG], MAX_IMAGE_BYTES))
    }

    fn text(&self) -> Option<String> {
        self.reader.text(self.types)
    }

    fn source_app(&self) -> Option<AppId> {
        self.reader.source_app(None)
    }

    fn rtf(&self) -> Option<Vec<u8>> {
        self.first(&RTF, MAX_RICH_BYTES)
    }

    fn html(&self) -> Option<Vec<u8>> {
        self.first(&[HTML], MAX_RICH_BYTES)
            .map(selection::decode_html)
    }
}

impl SourceLookups for Reader {
    fn owner(&self) -> Option<u32> {
        let owner = (self.conn.get_selection_owner(self.selection).ok()?)
            .reply()
            .ok()?
            .owner;
        (owner != x11rb::NONE).then_some(owner)
    }

    fn wm_pid(&self, window: u32) -> Option<Pid> {
        self.first_value(window, self.atoms._NET_WM_PID, AtomEnum::CARDINAL)
            .filter(|pid| *pid != 0)
            .map(Pid)
    }

    fn parent(&self, window: u32) -> Option<u32> {
        let tree = self.conn.query_tree(window).ok()?.reply().ok()?;
        (tree.parent != x11rb::NONE && tree.parent != self.root).then_some(tree.parent)
    }

    fn client_pid(&self, window: u32) -> Option<Pid> {
        let spec = ClientIdSpec {
            client: window,
            mask: ClientIdMask::LOCAL_CLIENT_PID,
        };
        let reply = self.conn.res_query_client_ids(&[spec]).ok()?.reply().ok()?;
        reply
            .ids
            .iter()
            .find(|id| id.spec.mask == ClientIdMask::LOCAL_CLIENT_PID)
            .and_then(|id| id.value.first().copied())
            .filter(|pid| *pid != 0)
            .map(Pid)
    }

    fn compositor_pid(&self) -> Option<Pid> {
        let check = self
            .first_value(
                self.root,
                self.atoms._NET_SUPPORTING_WM_CHECK,
                AtomEnum::WINDOW,
            )
            .filter(|window| *window != x11rb::NONE)?;
        self.wm_pid(check).or_else(|| self.client_pid(check))
    }

    fn active_window(&self) -> Option<u32> {
        self.first_value(self.root, self.atoms._NET_ACTIVE_WINDOW, AtomEnum::WINDOW)
            .filter(|window| *window != x11rb::NONE)
    }

    fn app(&self, pid: Pid) -> Option<AppId> {
        crate::owning_app(pid)?.app_id
    }
}
