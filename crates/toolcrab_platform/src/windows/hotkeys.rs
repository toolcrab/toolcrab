//! System-wide hotkeys through `RegisterHotKey` on the `toolcrab-hotkeys` thread: registered
//! for the thread (no window), so `WM_HOTKEY` arrives in its message queue and `on_event` runs
//! there. A double tap (`Key::Twice`) is watched by a low-level keyboard hook on the same
//! thread, installed only while one is asked for. Dropping the handle quits the thread, which
//! unregisters every key and removes the hook.

use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use ::windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use ::windows::Win32::System::LibraryLoader::GetModuleHandleW;
use ::windows::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
};
use ::windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, RegisterHotKey, UnregisterHotKey,
};
use ::windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, HC_ACTION, HHOOK, HOOKPROC, KBDLLHOOKSTRUCT, LLKHF_INJECTED,
    LLKHF_UP, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SetWindowsHookExW,
    UnhookWindowsHookEx, WH_KEYBOARD_LL, WINDOWS_HOOK_ID, WM_APP, WM_HOTKEY, WM_QUIT,
};
use anyhow::Context;

use super::keys;
use super::paste::is_down;
use crate::hotkey::bind_each;
use crate::{DoubleTap, HotkeyEvent, HotkeyRequest, Hotkeys, HotkeysState, HotkeysStatus, Key};

/// A key event the hook passes on to the thread's loop: `wParam` is the virtual key with
/// `UP_BIT` for a release, `lParam` the event's time in milliseconds.
const WM_TAP_KEY: u32 = WM_APP + 1;
const UP_BIT: usize = 1 << 16;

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
            _thread: None,
        })
    };
    let thread = match spawned {
        Ok(thread) => thread,
        Err(error) => return failed(format!("cannot start the hotkey thread: {error}")),
    };
    match start.recv() {
        Ok((thread_id, status)) => Box::new(WindowsHotkeys {
            status,
            _thread: Some(LoopThread {
                id: thread_id,
                thread: Some(thread),
            }),
        }),
        Err(_) => {
            let _ = thread.join();
            failed("the hotkey thread ended before it started".into())
        }
    }
}

struct WindowsHotkeys {
    status: HotkeysStatus,
    _thread: Option<LoopThread>,
}

impl Hotkeys for WindowsHotkeys {
    fn status(&self) -> HotkeysStatus {
        self.status.clone()
    }

    fn ask_again(&self) {}
}

/// A thread running a message loop until `WM_QUIT`, which dropping this posts and then waits
/// for the thread to end.
pub(super) struct LoopThread {
    pub(super) id: u32,
    pub(super) thread: Option<JoinHandle<()>>,
}

impl LoopThread {
    /// Starts thread `name` for a low-level hook: it makes its queue, runs at hook priority and
    /// calls `install`, then pumps messages (the hook runs within them) until `WM_QUIT`, removes
    /// the hook and drops what `install` gave with it. Returns once the hook is in, or why not.
    pub(super) fn spawn<K: 'static>(
        name: &str,
        install: impl FnOnce() -> anyhow::Result<(HHOOK, K)> + Send + 'static,
    ) -> anyhow::Result<Self> {
        let (started, start) = mpsc::sync_channel(1);
        let thread = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let id = start_queue();
                hurry_hook_thread();
                let (hook, kept) = match install() {
                    Ok(installed) => installed,
                    Err(error) => {
                        let _ = started.send(Err(error));
                        return;
                    }
                };
                let _ = started.send(Ok(id));
                let mut message = MSG::default();
                // SAFETY: `message` is a live MSG; the loop ends on WM_QUIT (0) or an error (-1).
                while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {}
                // SAFETY: the hook was installed on this thread and is removed once.
                let _ = unsafe { UnhookWindowsHookEx(hook) };
                drop(kept);
            })
            .with_context(|| format!("cannot start the {name} thread"))?;
        match start.recv() {
            Ok(Ok(id)) => Ok(Self {
                id,
                thread: Some(thread),
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(_) => {
                let _ = thread.join();
                anyhow::bail!("the {name} thread ended before it started")
            }
        }
    }
}

impl Drop for LoopThread {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            // SAFETY: plain values; posting to a thread that already ended only fails.
            let _ = unsafe { PostThreadMessageW(self.id, WM_QUIT, WPARAM(0), LPARAM(0)) };
            let _ = thread.join();
        }
    }
}

/// Makes this thread's message queue exist, so a `WM_QUIT` posted from now on is kept, and
/// returns the thread's id.
pub(super) fn start_queue() -> u32 {
    let mut message = MSG::default();
    // SAFETY: `message` is a live MSG; this removes nothing.
    let _ = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE) };
    // SAFETY: takes nothing, returns this thread's id.
    unsafe { GetCurrentThreadId() }
}

/// Raises this thread, which runs a low-level hook, to time-critical priority: Windows drops
/// a hook that answers too slowly without a word.
pub(super) fn hurry_hook_thread() {
    // SAFETY: this thread's pseudo handle; a refusal leaves its priority as it was.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
}

/// Installs `proc` as a low-level hook of `kind` run on this thread, which must pump messages
/// and remove the hook (`UnhookWindowsHookEx`) before it ends.
pub(super) fn low_level_hook(
    kind: WINDOWS_HOOK_ID,
    proc: HOOKPROC,
) -> ::windows::core::Result<HHOOK> {
    // SAFETY: `proc` stays valid for the process; the caller keeps the rest of the contract.
    unsafe { SetWindowsHookExW(kind, proc, GetModuleHandleW(None).ok().map(Into::into), 0) }
}

/// The keyboard hook: posts each key event a person typed (not an injected one, such as
/// Toolcrab's own paste) to this thread and passes it on unchanged.
unsafe extern "system" fn on_key(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for `HC_ACTION` a low-level keyboard hook's `lparam` points to the event.
        let event = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if !event.flags.contains(LLKHF_INJECTED) {
            let up = if event.flags.contains(LLKHF_UP) {
                UP_BIT
            } else {
                0
            };
            let key = WPARAM((event.vkCode as usize & 0xFFFF) | up);
            // SAFETY: plain values to this thread's own queue; a full queue only drops it.
            let _ = unsafe {
                PostThreadMessageW(
                    GetCurrentThreadId(),
                    WM_TAP_KEY,
                    key,
                    LPARAM(event.time as isize),
                )
            };
        }
    }
    // SAFETY: the event this hook was given, passed on as it came.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// The hotkey thread: registers the keys, reports its id and the status through `started`,
/// then reports each press until `WM_QUIT`, and unregisters them.
fn run(
    requests: Vec<HotkeyRequest>,
    on_event: Box<dyn Fn(HotkeyEvent) + Send>,
    started: mpsc::SyncSender<(u32, HotkeysStatus)>,
) {
    let thread_id = start_queue();
    let mut message = MSG::default();
    let mut next_id = 0;
    let mut taps: Vec<(DoubleTap, &'static str)> = Vec::new();
    let mut hook: Option<HHOOK> = None;
    let (registered, status) = bind_each(requests, |name, hotkey| {
        if let Key::Twice(key, side) = hotkey.key {
            if hook.is_none() {
                hurry_hook_thread();
                // This thread pumps messages and removes the hook below before it ends.
                let installed = low_level_hook(WH_KEYBOARD_LL, Some(on_key));
                hook = Some(installed.context("cannot watch the keyboard for a double tap")?);
            }
            taps.push((DoubleTap::new(key, side), name));
            return Ok(None);
        }
        let (modifiers, key) = keys::hotkey_code(hotkey)?;
        next_id += 1;
        // SAFETY: plain values; without a window the key belongs to this thread.
        unsafe { RegisterHotKey(None, next_id, HOT_KEY_MODIFIERS(modifiers), key) }
            .map_err(|error| keys::register_error(keys::win32_code(error.code().0)))?;
        Ok(Some((next_id, name)))
    });
    let registered: Vec<(i32, &'static str)> = registered.into_iter().flatten().collect();
    let _ = started.send((thread_id, status));

    // SAFETY: `message` is a live MSG; the loop ends on WM_QUIT (0) or an error (-1).
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        let mut pressed = Vec::new();
        match message.message {
            WM_HOTKEY => pressed.extend(
                registered
                    .iter()
                    .filter(|(id, _)| *id as usize == message.wParam.0)
                    .map(|(_, name)| *name),
            ),
            WM_TAP_KEY => {
                let key = (message.wParam.0 & 0xFFFF) as u16;
                let at = Duration::from_millis(message.lParam.0 as u64);
                if let Some(input) = keys::tap_input(key, message.wParam.0 & UP_BIT != 0) {
                    for (tap, name) in &mut taps {
                        tap.forget_released(input, |key| {
                            keys::tap_key_codes(key).iter().any(|&code| is_down(code))
                        });
                        if tap.feed(input, at) {
                            pressed.push(*name);
                        }
                    }
                }
            }
            _ => {}
        }
        for name in pressed {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                on_event(HotkeyEvent::Pressed(name))
            }))
            .is_err()
            {
                log::error!("hotkey handler panicked");
            }
        }
    }
    if let Some(hook) = hook {
        // SAFETY: the hook was installed on this thread and is removed once.
        let _ = unsafe { UnhookWindowsHookEx(hook) };
    }
    for (id, _) in registered {
        // SAFETY: `id` was registered on this thread and is released once.
        let _ = unsafe { UnregisterHotKey(None, id) };
    }
}
