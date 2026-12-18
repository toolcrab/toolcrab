//! Copy on select in an X11 session: the PRIMARY selection, which an app takes for the text the
//! user selects. A watch thread learns its owner changes through XFIXES; each read asks the owner
//! on its own short connection. Toolcrab never takes PRIMARY. The timing rules live in
//! `selection.rs`; the owner watch and the reader in `clipboard.rs`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xfixes::SelectionEventMask;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, Window,
};
use x11rb::rust_connection::RustConnection;

use super::clipboard::{Reader, next_event, owner_watch};
use super::selection::{self, Burst};
use crate::{
    AppId, AppIdKind, Editability, Selected, SelectionEnd, SelectionGesture, SelectionRead,
    SelectionSource, SelectionWatch,
};

/// The longest one read takes, every transfer included.
const READ_TIMEOUT: Duration = Duration::from_millis(500);

/// The PRIMARY selection of this X11 session.
pub(crate) struct X11Selection;

impl SelectionSource for X11Selection {
    fn watch(
        &self,
        on_gesture: Box<dyn Fn(SelectionGesture) + Send>,
    ) -> Result<Box<dyn SelectionWatch>> {
        let (conn, _, window, root) =
            owner_watch(b"PRIMARY", SelectionEventMask::SET_SELECTION_OWNER)?;
        let conn = Arc::new(conn);
        let stop = Arc::new(AtomicBool::new(false));
        let watching = (conn.clone(), stop.clone());
        std::thread::Builder::new()
            .name("selection watch".into())
            .spawn(move || watch(&watching.0, root, &watching.1, &*on_gesture))?;
        Ok(Box::new(Watch { conn, window, stop }))
    }

    fn read(&self, _end: SelectionEnd) -> Result<Option<Selected>> {
        let reader = Reader::new(b"PRIMARY", Instant::now() + READ_TIMEOUT)?;
        let Some(text) = reader.text(&reader.targets()) else {
            return Ok(None);
        };
        if text.is_empty() {
            return Ok(None);
        }
        let own = AppId::new(AppIdKind::Desktop, crate::APP_ID);
        Ok(Some(Selected::Text(SelectionRead {
            text,
            app: reader.source_app(Some(&own)),
            editability: Editability::Unknown,
            blocks: Vec::new(),
        })))
    }
}

/// Calls `on_gesture` once per new PRIMARY selection that settled and is no longer being dragged,
/// until `stop` is set or the connection breaks.
fn watch(
    conn: &RustConnection,
    root: Window,
    stop: &AtomicBool,
    on_gesture: &dyn Fn(SelectionGesture),
) {
    let mut burst = Burst::new(Burst::SELECTION_QUIET);
    loop {
        match next_event(conn, &burst) {
            // An app that drops its selection leaves no text to copy.
            Ok(Some(Event::XfixesSelectionNotify(notify))) if notify.owner != x11rb::NONE => {
                burst.owner_changed(Instant::now());
            }
            Ok(_) => {}
            Err(error) => {
                log::error!("the selection watch stopped: {error}");
                return;
            }
        }
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let buttons = || {
            if stop.load(Ordering::SeqCst) {
                return None;
            }
            let pointer = conn.query_pointer(root).ok()?.reply().ok()?;
            Some(u16::from(pointer.mask))
        };
        if burst.settled(Instant::now(), || false)
            && selection::await_release(buttons, std::thread::sleep)
        {
            on_gesture(SelectionGesture::Selected(SelectionEnd::default()));
        }
    }
}

/// The running watch; dropping it wakes its thread to stop.
struct Watch {
    conn: Arc<RustConnection>,
    window: Window,
    stop: Arc<AtomicBool>,
}

impl SelectionWatch for Watch {}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // With no event mask the server hands the event to the window's own client: this one.
        let wake = ClientMessageEvent::new(32, self.window, AtomEnum::NONE, [0u32; 5]);
        let sent = self
            .conn
            .send_event(false, self.window, EventMask::NO_EVENT, wake);
        if sent.is_err() || self.conn.flush().is_err() {
            log::warn!("the selection watch could not be woken to stop");
        }
    }
}
