//! The key watches (`watch_key_downs`, `watch_escape`) and the app watch (`watch_activations`),
//! each calling back on the thread that made it, which must pump messages (the main thread).
//! One low-level keyboard hook serves every key watch, on the `toolcrab-keys` thread while at
//! least one is held, so a busy main thread never slows the keyboard: it passes each key on and
//! posts each key-down (`watch_model::KeyState`) to a message-only window of that thread. A
//! foreground change comes from an out-of-context WinEvent hook, which Windows calls back on the
//! thread that installed it.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc;

use ::windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use ::windows::Win32::System::LibraryLoader::GetModuleHandleW;
use ::windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use ::windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, EVENT_SYSTEM_FOREGROUND, GetClassNameW,
    GetMessageW, HC_ACTION, HWND_MESSAGE, KBDLLHOOKSTRUCT, LLKHF_UP, MSG, PostMessageW,
    RegisterClassW, UnhookWindowsHookEx, WINDOW_EX_STYLE, WINDOW_STYLE, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WM_APP, WNDCLASSW,
};
use ::windows::core::{PCWSTR, w};
use anyhow::{Context, Result};

use super::hotkeys::{LoopThread, hurry_hook_thread, keyboard_hook, start_queue};
use super::watch_model::{KeyState, activation_counts};
use crate::{ActivationWatch, HotkeyRegistration};

const CLASS: PCWSTR = w!("ToolcrabWatches");
/// Posted to the watch window at each key-down; `WPARAM` is 1 for an Escape the Escape watch
/// hears, else 0.
const KEY_DOWN: u32 = WM_APP + 1;

/// A watch's callback.
type Call = Rc<dyn Fn()>;

/// What a key watch hears.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    KeyDowns,
    Escape,
}

/// The watches of this thread.
#[derive(Default)]
struct Watches {
    window: Option<HWND>,
    next: u64,
    keys: Vec<(u64, Kind, Call)>,
    /// The hook thread, while `keys` holds a watch.
    hook: Option<LoopThread>,
    activations: Vec<(isize, Call)>,
}

thread_local! {
    static WATCHES: RefCell<Watches> = RefCell::default();
    /// On the hook thread: the keys down and the window key-downs go to.
    static HOOKED: RefCell<(KeyState, isize)> = RefCell::default();
}

/// Calls `on_press` on this thread at each key-down, repeats included, of any app, until the
/// result is dropped.
pub(crate) fn watch_key_downs(on_press: Box<dyn Fn()>) -> Result<Box<dyn HotkeyRegistration>> {
    add_key_watch(Kind::KeyDowns, on_press)
}

/// Calls `on_press` on this thread at each Escape that is no repeat, of any app, until the
/// result is dropped.
pub(crate) fn watch_escape(on_press: Box<dyn Fn()>) -> Result<Box<dyn HotkeyRegistration>> {
    add_key_watch(Kind::Escape, on_press)
}

struct KeyWatch(u64);

impl HotkeyRegistration for KeyWatch {}

impl Drop for KeyWatch {
    fn drop(&mut self) {
        let hook = WATCHES.with_borrow_mut(|watches| {
            watches.keys.retain(|(id, ..)| *id != self.0);
            if watches.keys.is_empty() {
                watches.hook.take()
            } else {
                None
            }
        });
        drop(hook);
    }
}

fn add_key_watch(kind: Kind, on_press: Box<dyn Fn()>) -> Result<Box<dyn HotkeyRegistration>> {
    let window = window()?;
    let needs_hook = WATCHES.with_borrow(|watches| watches.hook.is_none());
    let hook = if needs_hook {
        Some(start_hook(window)?)
    } else {
        None
    };
    let id = WATCHES.with_borrow_mut(|watches| {
        if hook.is_some() {
            watches.hook = hook;
        }
        watches.next += 1;
        watches.keys.push((watches.next, kind, Rc::from(on_press)));
        watches.next
    });
    Ok(Box::new(KeyWatch(id)))
}

/// This thread's message-only window, made at the first ask and kept.
fn window() -> Result<HWND> {
    if let Some(window) = WATCHES.with_borrow(|watches| watches.window) {
        return Ok(window);
    }
    // SAFETY: asks for this process's own module.
    let instance = unsafe { GetModuleHandleW(None) }.context("no module handle")?;
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: instance.into(),
        lpszClassName: CLASS,
        ..Default::default()
    };
    // SAFETY: a static class name and a live window procedure; a second thread's registration
    // fails as the class exists, and the window below is made from it all the same.
    let _ = unsafe { RegisterClassW(&class) };
    // SAFETY: the class is registered in this process; a message-only window is never shown.
    let window = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            PCWSTR::null(),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance.into()),
            None,
        )
    }
    .context("cannot create the window of the key watches")?;
    WATCHES.with_borrow_mut(|watches| watches.window = Some(window));
    Ok(window)
}

/// Starts the `toolcrab-keys` thread with the keyboard hook, which posts to `window`.
fn start_hook(window: HWND) -> Result<LoopThread> {
    let target = window.0 as isize;
    let (started, start) = mpsc::sync_channel(1);
    let thread = std::thread::Builder::new()
        .name("toolcrab-keys".into())
        .spawn(move || {
            let id = start_queue();
            hurry_hook_thread();
            HOOKED.with_borrow_mut(|hooked| hooked.1 = target);
            let hook = match keyboard_hook(Some(on_key)) {
                Ok(hook) => hook,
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
        })
        .context("cannot start the key watch thread")?;
    match start.recv() {
        Ok(Ok(id)) => Ok(LoopThread {
            id,
            thread: Some(thread),
        }),
        Ok(Err(error)) => {
            let _ = thread.join();
            Err(error).context("cannot watch the keyboard")
        }
        Err(_) => {
            let _ = thread.join();
            anyhow::bail!("the key watch thread ended before it started")
        }
    }
}

/// The keyboard hook: posts each key-down to the watch window and passes every key on
/// unchanged. Which key it was stays here.
unsafe extern "system" fn on_key(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for `HC_ACTION` a low-level keyboard hook's `lparam` points to the event.
        let event = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let (down, target) = HOOKED.with_borrow_mut(|(keys, target)| {
            let down = keys.feed(
                event.vkCode as u16,
                event.flags.contains(LLKHF_UP),
                event.dwExtraInfo,
                event.time,
            );
            (down, *target)
        });
        if let Some(down) = down {
            // SAFETY: plain values to a window of this process; a full queue only drops it.
            let _ = unsafe {
                PostMessageW(
                    Some(HWND(target as _)),
                    KEY_DOWN,
                    WPARAM(usize::from(down.for_escape())),
                    LPARAM(0),
                )
            };
        }
    }
    // SAFETY: the event this hook was given, passed on as it came.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == KEY_DOWN {
        let escape = wparam.0 == 1;
        let heard: Vec<Call> = WATCHES.with_borrow(|watches| {
            watches
                .keys
                .iter()
                .filter(|(_, kind, _)| *kind == Kind::KeyDowns || escape)
                .map(|(.., call)| call.clone())
                .collect()
        });
        heard.iter().for_each(|call| run("a key watch", call));
        return LRESULT(0);
    }
    // SAFETY: the arguments this procedure was given.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

/// Calls `call`, a callback of `what`, keeping a panic from crossing into Windows.
fn run(what: &str, call: &Call) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| call())).is_err() {
        log::error!("{what} panicked");
    }
}

struct Activations(isize);

impl ActivationWatch for Activations {}

impl Drop for Activations {
    fn drop(&mut self) {
        // SAFETY: the hook was installed on this thread and is removed once.
        let _ = unsafe { UnhookWinEvent(HWINEVENTHOOK(self.0 as _)) };
        WATCHES.with_borrow_mut(|watches| watches.activations.retain(|(id, _)| *id != self.0));
    }
}

/// Calls `on_activate` on this thread each time a window of another app comes to the front,
/// the shell's passing switch windows aside (`watch_model::activation_counts`), until the
/// result is dropped.
pub(crate) fn watch_activations(
    on_activate: Box<dyn Fn() + Send>,
) -> Result<Box<dyn ActivationWatch>> {
    // SAFETY: `on_foreground` stays valid for the process; out of context it runs on this
    // thread while it pumps messages, and the hook is removed on drop.
    let hook = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(on_foreground),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    anyhow::ensure!(!hook.is_invalid(), "cannot watch the app in front");
    let id = hook.0 as isize;
    let call: Rc<dyn Fn() + Send> = Rc::from(on_activate);
    WATCHES.with_borrow_mut(|watches| watches.activations.push((id, call)));
    Ok(Box::new(Activations(id)))
}

unsafe extern "system" fn on_foreground(
    hook: HWINEVENTHOOK,
    _event: u32,
    window: HWND,
    object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    if !activation_counts(!window.is_invalid(), object, &class_name(window)) {
        return;
    }
    let id = hook.0 as isize;
    let heard: Vec<Call> = WATCHES.with_borrow(|watches| {
        watches
            .activations
            .iter()
            .filter(|(hook, _)| *hook == id)
            .map(|(_, call)| call.clone())
            .collect()
    });
    heard
        .iter()
        .for_each(|call| run("an activation watch", call));
}

/// The class name of `window`; empty when it has none or is gone.
fn class_name(window: HWND) -> String {
    let mut name = [0u16; 64];
    // SAFETY: `name` is a live buffer of the length passed.
    let length = unsafe { GetClassNameW(window, &mut name) };
    String::from_utf16_lossy(&name[..usize::try_from(length).unwrap_or(0)])
}
