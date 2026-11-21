//! The X11 CLIPBOARD selection, also under XWayland (mutter bridges Wayland copies to it). One
//! watcher thread per process counts owner changes through XFIXES; each read asks the owner on
//! its own short connection, bounded by `READ_TIMEOUT`. The rules live in `selection.rs`.

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::xfixes::{self, ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, GetPropertyReply, Property,
    Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::{COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT, CURRENT_TIME};

use super::selection::{
    self, Burst, Chunk, HTML, KINDS, LastRead, MAX_FILE_LIST_BYTES, MAX_IMAGE_BYTES,
    MAX_TARGETS_BYTES, MAX_TEXT_BYTES, PNG, RTF, Reread, TEXT, TRANSFER_SLOTS, Transfer,
};
use crate::pasteboard_kind::{MAX_RICH_BYTES, RawPasteboard, read_offer};
use crate::{AppId, Pasteboard, PasteboardContent, PasteboardRead, RichText, Unsupported};

/// How long the capability probe waits for the X server.
pub(super) const PROBE_TIMEOUT: Duration = Duration::from_millis(500);
/// The longest one read takes, every transfer included.
const READ_TIMEOUT: Duration = Duration::from_secs(3);
const RETRY_PAUSE: Duration = Duration::from_millis(150);
const POLL_PAUSE: Duration = Duration::from_millis(5);

/// Owner changes seen, a burst counted once; shared by every `X11Clipboard`.
static CHANGES: AtomicI64 = AtomicI64::new(0);
/// Every owner change, counted at once: a read checks it did not span one.
static OWNER_EVENTS: AtomicU64 = AtomicU64::new(0);
static WATCHER: OnceLock<Result<(), String>> = OnceLock::new();
/// The last kept read, which decides what a clipboard manager's restore of it reads as.
static LAST_READ: Mutex<LastRead> = Mutex::new(LastRead::Unknown);

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        CLIPBOARD,
        TARGETS,
        INCR,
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

/// The clipboard, its watcher started at the first call.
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

    // `convert_selection` asks at CURRENT_TIME, so a copy landing mid-read answers the rest of
    // it, and `CHANGES` moves only once that copy's burst settles.
    fn read(&self) -> Result<PasteboardRead> {
        let deadline = Instant::now() + READ_TIMEOUT;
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

    fn write(&self, _: &PasteboardContent, _: &RichText, _: bool) -> Result<()> {
        Err(Unsupported("writing the clipboard").into())
    }
}

fn last_read() -> std::sync::MutexGuard<'static, LastRead> {
    LAST_READ.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One read on its own connection, with the targets it was offered; closing the connection
/// destroys the window and every transfer property left on it.
fn read_once(last: &LastRead, deadline: Instant) -> Result<(Vec<String>, PasteboardRead)> {
    let reader = Reader::new(deadline)?;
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

fn start_watcher() -> Result<()> {
    let (conn, number) = x11rb::connect(None).context("no X11 display")?;
    let root = conn.setup().roots[number].root;
    conn.xfixes_query_version(5, 0)?.reply()?;
    let clipboard = conn.intern_atom(false, b"CLIPBOARD")?.reply()?.atom;
    let window = hidden_window(&conn, root, EventMask::NO_EVENT)?;
    let changes = SelectionEventMask::SET_SELECTION_OWNER
        | SelectionEventMask::SELECTION_WINDOW_DESTROY
        | SelectionEventMask::SELECTION_CLIENT_CLOSE;
    conn.xfixes_select_selection_input(window, clipboard, changes)?
        .check()?;
    std::thread::Builder::new()
        .name("clipboard watch".into())
        .spawn(move || watch(&conn))?;
    // Targets only, never data: a password copied before the start keeps its put-back concealed.
    let targets = Reader::new(Instant::now() + PROBE_TIMEOUT)
        .ok()
        .and_then(|reader| reader.target_names());
    *last_read() = LastRead::at_start(targets.as_deref());
    Ok(())
}

/// Counts the owner changes until the connection breaks: blocked while no burst is open.
fn watch(conn: &RustConnection) {
    let mut burst = Burst::default();
    loop {
        let event = match burst.wait(Instant::now()) {
            None => conn.wait_for_event().map(Some),
            Some(left) => conn.poll_for_event().inspect(|event| {
                if event.is_none() {
                    std::thread::sleep(left.min(POLL_PAUSE));
                }
            }),
        };
        match event {
            Ok(Some(Event::XfixesSelectionNotify(_))) => {
                OWNER_EVENTS.fetch_add(1, Ordering::SeqCst);
                burst.owner_changed(Instant::now());
            }
            Ok(_) => {}
            Err(error) => {
                eprintln!("toolcrab: the clipboard watch stopped: {error}");
                return;
            }
        }
        if burst.settled(Instant::now()) {
            CHANGES.fetch_add(1, Ordering::SeqCst);
        }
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

/// One read's connection and requestor window; every wait ends at `deadline`. Each fetch takes
/// the next of `slots` as its transfer property.
struct Reader {
    conn: RustConnection,
    window: Window,
    atoms: Atoms,
    slots: [Atom; TRANSFER_SLOTS],
    fetches: Cell<usize>,
    deadline: Instant,
}

impl Reader {
    fn new(deadline: Instant) -> Result<Self> {
        let (conn, number) = x11rb::connect(None).context("no X11 display")?;
        let root = conn.setup().roots[number].root;
        let atoms = Atoms::new(&conn)?.reply()?;
        let window = hidden_window(&conn, root, EventMask::PROPERTY_CHANGE)?;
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
    fn targets(&self) -> Vec<String> {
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
            .convert_selection(
                self.window,
                self.atoms.CLIPBOARD,
                target,
                property,
                CURRENT_TIME,
            )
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
        let target = selection::first_offered(self.types, &TEXT)?;
        let bytes = self.reader.fetch(target, MAX_TEXT_BYTES)?;
        Some(selection::decode_text(target, bytes))
    }

    fn source_app(&self) -> Option<AppId> {
        None
    }

    fn rtf(&self) -> Option<Vec<u8>> {
        self.first(&RTF, MAX_RICH_BYTES)
    }

    fn html(&self) -> Option<Vec<u8>> {
        self.first(&[HTML], MAX_RICH_BYTES)
            .map(selection::decode_html)
    }
}
