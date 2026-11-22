//! System-wide hotkeys through `RegisterHotKey` on the `toolcrab-hotkeys` thread: registered
//! for the thread (no window), so `WM_HOTKEY` arrives in its message queue and `on_event` runs
//! there. Dropping the handle quits the thread, which unregisters every key.

use std::sync::mpsc;
use std::thread::JoinHandle;

use ::windows::Win32::Foundation::{LPARAM, WPARAM};
use ::windows::Win32::System::Threading::GetCurrentThreadId;
use ::windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, RegisterHotKey, UnregisterHotKey,
};
use ::windows::Win32::UI::WindowsAndMessaging::{
    GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_HOTKEY, WM_QUIT,
};

use super::keys;
use crate::hotkey::bind_each;
use crate::{HotkeyEvent, HotkeyRequest, Hotkeys, HotkeysState, HotkeysStatus};

pub(crate) fn register_hotkeys(
    requests: Vec<HotkeyRequest>,
    on_event: Box<dyn Fn(HotkeyEvent) + Send>,
) -> Box<dyn Hotkeys> {
    let (started, start) = mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new()
        .name("toolcrab-hotkeys".into())
        .spawn(move || run(requests, on_event, started));
    let failed = |message: String| {
        Box::new(WindowsHotkeys {
            status: HotkeysStatus {
                state: HotkeysState::Failed(message),
                bindings: Vec::new(),
            },
            thread: None,
        })
    };
    let thread = match spawned {
        Ok(thread) => thread,
        Err(error) => return failed(format!("cannot start the hotkey thread: {error}")),
    };
    match start.recv() {
        Ok((thread_id, status)) => Box::new(WindowsHotkeys {
            status,
            thread: Some((thread_id, thread)),
        }),
        Err(_) => {
            let _ = thread.join();
            failed("the hotkey thread ended before it started".into())
        }
    }
}

struct WindowsHotkeys {
    status: HotkeysStatus,
    thread: Option<(u32, JoinHandle<()>)>,
}

impl Hotkeys for WindowsHotkeys {
    fn status(&self) -> HotkeysStatus {
        self.status.clone()
    }

    fn ask_again(&self) {}
}

impl Drop for WindowsHotkeys {
    fn drop(&mut self) {
        if let Some((thread_id, thread)) = self.thread.take() {
            // SAFETY: plain values; posting to a thread that already ended only fails.
            let _ = unsafe { PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
            let _ = thread.join();
        }
    }
}

/// The hotkey thread: registers the keys, reports its id and the status through `started`,
/// then reports each press until `WM_QUIT`, and unregisters them.
fn run(
    requests: Vec<HotkeyRequest>,
    on_event: Box<dyn Fn(HotkeyEvent) + Send>,
    started: mpsc::SyncSender<(u32, HotkeysStatus)>,
) {
    let mut message = MSG::default();
    // SAFETY: `message` is a live MSG; this only makes the thread's message queue exist, so a
    // `WM_QUIT` posted from now on is kept.
    let _ = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE) };
    // SAFETY: takes nothing, returns this thread's id.
    let thread_id = unsafe { GetCurrentThreadId() };
    let mut next_id = 0;
    let (registered, status) = bind_each(requests, |name, hotkey| {
        let (modifiers, key) = keys::hotkey_code(hotkey)?;
        next_id += 1;
        // SAFETY: plain values; without a window the key belongs to this thread.
        unsafe { RegisterHotKey(None, next_id, HOT_KEY_MODIFIERS(modifiers), key) }
            .map_err(|error| keys::register_error(keys::win32_code(error.code().0)))?;
        Ok((next_id, name))
    });
    let _ = started.send((thread_id, status));

    // SAFETY: `message` is a live MSG; the loop ends on WM_QUIT (0) or an error (-1).
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        if message.message != WM_HOTKEY {
            continue;
        }
        let pressed = registered
            .iter()
            .find(|(id, _)| *id as usize == message.wParam.0);
        if let Some(&(_, name)) = pressed
            && std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                on_event(HotkeyEvent::Pressed(name))
            }))
            .is_err()
        {
            eprintln!("toolcrab: hotkey handler panicked");
        }
    }
    for (id, _) in registered {
        // SAFETY: `id` was registered on this thread and is released once.
        let _ = unsafe { UnregisterHotKey(None, id) };
    }
}
