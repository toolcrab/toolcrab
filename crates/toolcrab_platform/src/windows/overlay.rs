//! What the island's overlay window needs beyond GPUI on Windows. GPUI's pop-up window is
//! topmost and a tool window; this makes it layered and never activated by a click (a subclass
//! answers `WM_MOUSEACTIVATE`), lets clicks through with `WS_EX_TRANSPARENT` while it takes no
//! pointer, gives it keyboard focus on request, and hides it while a full-screen window covers
//! the primary monitor. The pointer and the screens are polled on their own threads: a poll is a
//! few cheap calls, needs no system-wide hook, and stops when the watch is dropped.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ::windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use ::windows::Win32::Graphics::Dwm::{
    DWMNCRP_DISABLED, DWMWA_BORDER_COLOR, DWMWA_CLOAKED, DWMWA_COLOR_NONE,
    DWMWA_NCRENDERING_POLICY, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
    DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use ::windows::Win32::Graphics::Gdi::{ClientToScreen, MONITOR_DEFAULTTONULL, MonitorFromWindow};
use ::windows::Win32::UI::HiDpi::GetDpiForWindow;
use ::windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LBUTTON, VK_LWIN, VK_MENU, VK_RBUTTON, VK_RWIN,
    VK_SHIFT,
};
use ::windows::Win32::UI::Shell::{
    DefSubclassProc, GetWindowSubclass, QUNS_BUSY, QUNS_PRESENTATION_MODE,
    QUNS_RUNNING_D3D_FULL_SCREEN, RemoveWindowSubclass, SHQueryUserNotificationState,
    SetWindowSubclass,
};
use ::windows::Win32::UI::WindowsAndMessaging::{
    GW_HWNDNEXT, GWL_EXSTYLE, GWL_STYLE, GetClientRect, GetCursorPos, GetForegroundWindow,
    GetLayeredWindowAttributes, GetShellWindow, GetWindow, GetWindowDisplayAffinity,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, HWND_TOPMOST, IsIconic, IsWindow,
    IsWindowVisible, LWA_ALPHA, MA_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow,
    SetLayeredWindowAttributes, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos,
    ShowWindowAsync, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_MOUSEACTIVATE, WM_NCCALCSIZE,
    WM_NCDESTROY,
};
use anyhow::{Context, Result, anyhow, bail};

use super::monitors::{monitor, monitors, primary_dpi};
use super::overlay_model::{
    Below, SLOW_POLL, Sample, ShellState, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, click_through,
    cover_command, covers_island, events_for_watcher, excludes_from_capture, frame_pixels,
    kept_through_cover, next_foreground, overlay_style, panel_style, pointer_events, poll_interval,
};
use super::screens::scale;
use crate::{ModifierKey, PointerEvent, PointerWatch, ScreenRect, ScreenWatch};

/// The overlay window (0: none yet), which the screen watch hides over full-screen windows.
static OVERLAY: AtomicIsize = AtomicIsize::new(0);
/// A full-screen window covers the primary monitor; the pointer watch reports nothing then.
static COVERED: AtomicBool = AtomicBool::new(false);
/// The window and state `cover` last applied: a window not seen before is shown already.
static APPLIED: Mutex<(isize, bool)> = Mutex::new((0, false));
/// The window that was in the foreground when the overlay took the keyboard.
static PREVIOUS: AtomicIsize = AtomicIsize::new(0);

const SUBCLASS_ID: usize = 0x7463_6973;
/// How often the screens and the foreground window are looked at.
const SCREEN_POLL: Duration = Duration::from_millis(500);

fn hwnd_of(window: &dyn raw_window_handle::HasWindowHandle) -> Result<HWND> {
    let handle = window
        .window_handle()
        .map_err(|error| anyhow!("the window has no handle: {error}"))?;
    let raw_window_handle::RawWindowHandle::Win32(handle) = handle.as_raw() else {
        bail!("the overlay is not a Win32 window");
    };
    Ok(HWND(handle.hwnd.get() as *mut _))
}

fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut _)
}

fn primary_scale() -> f64 {
    scale(primary_dpi())
}

fn exstyle(window: HWND) -> u32 {
    // SAFETY: reading a style of a live window.
    unsafe { GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 }
}

fn set_exstyle(window: HWND, style: u32) {
    // SAFETY: a live window of this thread; only its extended style changes.
    unsafe { SetWindowLongPtrW(window, GWL_EXSTYLE, style as isize) };
}

/// Answers `WM_MOUSEACTIVATE` with "do not activate" (GPUI's own answer activates the window on
/// every click) and `WM_NCCALCSIZE` with "the whole window is client area" (the base style keeps
/// caption bits, so Windows would inset the client by the frame the island never shows), and passes
/// every other message on.
unsafe extern "system" fn overlay_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    match message {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCCALCSIZE => LRESULT(0),
        WM_NCDESTROY => {
            // SAFETY: removes this procedure from the window being destroyed.
            unsafe {
                let _ = RemoveWindowSubclass(window, Some(overlay_proc), id);
                DefSubclassProc(window, message, wparam, lparam)
            }
        }
        // SAFETY: the arguments are the ones the window procedure got.
        _ => unsafe { DefSubclassProc(window, message, wparam, lparam) },
    }
}

/// Makes the window an overlay (once) and places it at `frame` (global points) above every
/// window that is not topmost.
pub(crate) fn set_overlay_frame(
    window: &dyn raw_window_handle::HasWindowHandle,
    frame: ScreenRect,
) -> Result<()> {
    let window = hwnd_of(window)?;
    place_topmost(window, frame).context("cannot place the island window")?;
    let before = exstyle(window);
    let style = overlay_style(before);
    if style == before {
        return Ok(());
    }
    // Before the style changes, so that a failure leaves the window as it was and the next call
    // tries again.
    if !subclass(window) {
        bail!("cannot keep the island window from being activated");
    }
    set_exstyle(window, style);
    // SAFETY: a live window of this thread; opaque, so the layered window shows what GPUI draws.
    if let Err(error) =
        unsafe { SetLayeredWindowAttributes(window, Default::default(), 255, LWA_ALPHA) }
    {
        // A layered window without its attributes is never drawn, and one that is not layered
        // cannot let clicks through: the island goes for the rest of the run.
        set_exstyle(window, before);
        // SAFETY: an asynchronous request about a live window.
        let _ = unsafe { ShowWindowAsync(window, SW_HIDE) };
        crate::capabilities::withdraw(crate::Capability::OverlayWindows);
        bail!("cannot make the island window layered: {error}");
    }
    drop_frame(window);
    OVERLAY.store(window.0 as isize, Ordering::SeqCst);
    apply_cover();
    Ok(())
}

/// Makes the window a panel (once) and places it at `frame` (global points) above every window
/// that is not topmost; unlike the overlay it is not layered and the screen watch leaves it be.
pub(crate) fn set_panel_frame(
    window: &dyn raw_window_handle::HasWindowHandle,
    frame: ScreenRect,
) -> Result<()> {
    let window = hwnd_of(window)?;
    place_topmost(window, frame).context("cannot place the panel window")?;
    // SAFETY: a live window of this thread; asks only whether `overlay_proc` is installed.
    let installed =
        unsafe { GetWindowSubclass(window, Some(overlay_proc), SUBCLASS_ID, None) }.as_bool();
    let before = exstyle(window);
    let style = panel_style(before);
    if installed && style == before {
        return Ok(());
    }
    if !installed && !subclass(window) {
        bail!("cannot keep the panel window from being activated");
    }
    if style != before {
        set_exstyle(window, style);
    }
    drop_frame(window);
    Ok(())
}

/// Moves the window to `frame` (global points, at the primary monitor's scale) on top of every
/// window that is not topmost, without activating it.
fn place_topmost(window: HWND, frame: ScreenRect) -> ::windows::core::Result<()> {
    let (x, y, width, height) = frame_pixels(frame, primary_scale());
    // SAFETY: a live window of this thread; plain values.
    unsafe {
        SetWindowPos(
            window,
            Some(HWND_TOPMOST),
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE,
        )
    }
}

/// Installs `overlay_proc`; false when Windows refuses.
fn subclass(window: HWND) -> bool {
    // SAFETY: a live window of this thread; `overlay_proc` takes no data.
    unsafe { SetWindowSubclass(window, Some(overlay_proc), SUBCLASS_ID, 0) }.as_bool()
}

/// Removes the frame Windows draws and has the client area recalculated through `overlay_proc`.
fn drop_frame(window: HWND) {
    remove_dwm_frame(window);
    // SAFETY: a live window of this thread; only asks Windows to recalculate the client area.
    let _ = unsafe {
        SetWindowPos(
            window,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
}

/// Takes away the border, the shadow and the rounded corners Windows 11 draws round a top-level
/// window; older builds do not know them, so a failure changes nothing.
fn remove_dwm_frame(window: HWND) {
    let set = |attribute, value: u32| {
        // SAFETY: a live window of this thread; `value` is a live local of the 4 bytes given.
        let _ = unsafe {
            DwmSetWindowAttribute(
                window,
                attribute,
                (&raw const value).cast(),
                size_of::<u32>() as u32,
            )
        };
    };
    set(DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE);
    set(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND.0 as u32);
    set(DWMWA_NCRENDERING_POLICY, DWMNCRP_DISABLED.0 as u32);
}

/// Takes the pointer on the whole window (`takes_pointer`) or lets every click through.
pub(crate) fn set_takes_pointer(
    window: &dyn raw_window_handle::HasWindowHandle,
    takes_pointer: bool,
) -> Result<()> {
    let window = hwnd_of(window)?;
    let before = exstyle(window);
    let style = click_through(before, takes_pointer);
    if style != before {
        set_exstyle(window, style);
    }
    Ok(())
}

/// The window's extended styles, frame and capture affinity as one line.
pub(crate) fn overlay_debug(window: &dyn raw_window_handle::HasWindowHandle) -> Result<String> {
    use super::overlay_model::{
        WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
        WS_EX_TRANSPARENT,
    };
    let window = hwnd_of(window)?;
    let style = exstyle(window);
    let mut rect = RECT::default();
    // SAFETY: `rect` is a live local.
    unsafe { GetWindowRect(window, &mut rect) }.context("cannot read the island's frame")?;
    let mut client = RECT::default();
    let mut origin = POINT::default();
    // SAFETY: `client` and `origin` are live locals.
    let _ = unsafe { GetClientRect(window, &mut client) };
    // SAFETY: as above.
    let _ = unsafe { ClientToScreen(window, &mut origin) };
    // SAFETY: reading the style of a live window.
    let base = unsafe { GetWindowLongPtrW(window, GWL_STYLE) } as u32;
    let mut affinity = 0u32;
    // SAFETY: `affinity` is a live local.
    let _ = unsafe { GetWindowDisplayAffinity(window, &mut affinity) };
    let dwm = |attribute| {
        let mut value = 0u32;
        // SAFETY: `value` is a live local of the 4 bytes given.
        unsafe {
            DwmGetWindowAttribute(
                window,
                attribute,
                (&raw mut value).cast(),
                size_of::<u32>() as u32,
            )
        }
        .ok()
        .map(|()| value)
    };
    let mut alpha = 0u8;
    // SAFETY: `alpha` is a live local.
    let _ = unsafe { GetLayeredWindowAttributes(window, None, Some(&mut alpha), None) };
    let flag = |bit: u32| u8::from(style & bit != 0);
    Ok(format!(
        "exstyle {style:#010x} topmost {} tool {} appwindow {} noactivate {} layered {} \
         click-through {} visible {} frame {},{} {}x{} px dpi {} primary dpi {} affinity {affinity:#x} \
         covered {} cloaked {} alpha {alpha} style {base:#010x} client {},{} {}x{} px",
        flag(WS_EX_TOPMOST),
        flag(WS_EX_TOOLWINDOW),
        flag(WS_EX_APPWINDOW),
        flag(WS_EX_NOACTIVATE),
        flag(WS_EX_LAYERED),
        flag(WS_EX_TRANSPARENT),
        // SAFETY: a plain query of a live window.
        u8::from(unsafe { IsWindowVisible(window) }.as_bool()),
        rect.left,
        rect.top,
        rect.right - rect.left,
        rect.bottom - rect.top,
        // SAFETY: a plain query of a live window.
        unsafe { GetDpiForWindow(window) },
        primary_dpi(),
        u8::from(COVERED.load(Ordering::SeqCst)),
        dwm(DWMWA_CLOAKED).unwrap_or(0),
        origin.x,
        origin.y,
        client.right - client.left,
        client.bottom - client.top,
    ))
}

/// Makes the overlay the foreground window, remembering the one it takes the keyboard from.
pub(crate) fn focus_overlay(window: &dyn raw_window_handle::HasWindowHandle) -> Result<()> {
    let window = hwnd_of(window)?;
    // SAFETY: plain queries and a request about a live window of this thread.
    unsafe {
        if !IsWindowVisible(window).as_bool() {
            bail!("the island is hidden behind a full-screen window");
        }
        let previous = GetForegroundWindow();
        if previous != window {
            PREVIOUS.store(previous.0 as isize, Ordering::SeqCst);
        }
        if !SetForegroundWindow(window).as_bool() {
            bail!("Windows kept another window in the foreground");
        }
    }
    Ok(())
}

/// Gives the foreground back, only while the overlay still has it (a click elsewhere already
/// moved it): to the window the overlay took it from, or when that is gone to the next window
/// below that can have it, so that a closed overlay never keeps the keyboard.
pub(crate) fn unfocus_overlay(window: &dyn raw_window_handle::HasWindowHandle) -> Result<()> {
    let window = hwnd_of(window)?;
    let previous = hwnd(PREVIOUS.swap(0, Ordering::SeqCst));
    // SAFETY: plain queries; the earlier window may be gone, which `IsWindow` tells.
    unsafe {
        if GetForegroundWindow() != window {
            return Ok(());
        }
        if !previous.is_invalid() && IsWindow(Some(previous)).as_bool() {
            let _ = SetForegroundWindow(previous);
        } else {
            give_foreground_below(window);
        }
    }
    Ok(())
}

/// The most windows looked at below the overlay.
const BELOW_LIMIT: usize = 64;

/// Makes the first window below `window` that can have the keyboard the foreground window, the
/// desktop shell when there is none.
fn give_foreground_below(window: HWND) {
    let mut handles = Vec::new();
    let mut current = window;
    // SAFETY: plain queries; a window that vanished ends the walk.
    while handles.len() < BELOW_LIMIT
        && let Ok(next) = unsafe { GetWindow(current, GW_HWNDNEXT) }
        && !next.is_invalid()
    {
        handles.push(next);
        current = next;
    }
    let stack: Vec<Below> = handles.iter().map(|handle| below(*handle)).collect();
    // SAFETY: a plain query.
    let target =
        next_foreground(&stack).map_or_else(|| unsafe { GetShellWindow() }, |i| handles[i]);
    if !target.is_invalid() {
        // SAFETY: a request about a window that may be gone, which Windows refuses.
        let _ = unsafe { SetForegroundWindow(target) };
    }
}

/// What `next_foreground` needs to know about `window`.
fn below(window: HWND) -> Below {
    let mut owner = 0u32;
    let mut cloaked = 0u32;
    // SAFETY: plain queries; `owner` and `cloaked` are live locals of the sizes given.
    unsafe {
        GetWindowThreadProcessId(window, Some(&raw mut owner));
        let _ = DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        );
    }
    Below {
        // SAFETY: plain queries of a window that may be gone.
        visible: unsafe { IsWindowVisible(window) }.as_bool(),
        minimized: unsafe { IsIconic(window) }.as_bool(),
        cloaked: cloaked != 0,
        ours: owner == std::process::id(),
        auxiliary: exstyle(window) & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) != 0,
    }
}

/// Whether this Windows can keep a window out of screen capture.
pub(crate) fn capture_support() -> crate::Support {
    if excludes_from_capture(super::audio::build_number()) {
        crate::Support::Available
    } else {
        crate::Support::Absent
    }
}

/// Keeps the window out of screenshots, recordings and screen sharing, or lets them see it.
pub(crate) fn set_capture_hidden(
    window: &dyn raw_window_handle::HasWindowHandle,
    hidden: bool,
) -> Result<()> {
    let window = hwnd_of(window)?;
    let affinity = if hidden {
        WDA_EXCLUDEFROMCAPTURE
    } else {
        WDA_NONE
    };
    // SAFETY: a live top-level window of this process.
    unsafe { SetWindowDisplayAffinity(window, affinity) }
        .context("cannot change whether screen capture sees the window")
}

fn key_down(key: VIRTUAL_KEY) -> bool {
    // SAFETY: a plain query of the keyboard state.
    let state = unsafe { GetAsyncKeyState(i32::from(key.0)) };
    state < 0
}

/// Whether `key` is held now: Option is Alt, Command a Windows key; Fn never reaches Windows.
pub(crate) fn modifier_held(key: ModifierKey) -> bool {
    match key {
        ModifierKey::Option => key_down(VK_MENU),
        ModifierKey::Control => key_down(VK_CONTROL),
        ModifierKey::Command => key_down(VK_LWIN) || key_down(VK_RWIN),
        ModifierKey::Shift => key_down(VK_SHIFT),
        ModifierKey::Fn => false,
    }
}

/// A thread that runs `tick` until it is dropped; `tick` returns how long to wait.
struct Poller {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Poller {
    fn start(name: &str, mut tick: impl FnMut() -> Duration + Send + 'static) -> Result<Self> {
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name(name.into())
            .spawn(
                move || {
                    while let Err(RecvTimeoutError::Timeout) = stopped.recv_timeout(tick()) {}
                },
            )
            .with_context(|| format!("cannot start the {name} thread"))?;
        Ok(Self {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

impl Drop for Poller {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take()
            && thread.thread().id() != std::thread::current().id()
        {
            let _ = thread.join();
        }
    }
}

impl ScreenWatch for Poller {}

pub(crate) fn pointer_position() -> Option<(f64, f64)> {
    sample().map(|sample| (sample.x, sample.y))
}

/// The cursor (global points) and whether a mouse button is down; `None` while Windows does
/// not say (a secure desktop).
fn sample() -> Option<Sample> {
    let mut at = POINT::default();
    // SAFETY: `at` is a live local.
    unsafe { GetCursorPos(&mut at) }.ok()?;
    let scale = primary_scale();
    Some(Sample {
        x: f64::from(at.x) / scale,
        y: f64::from(at.y) / scale,
        pressed: key_down(VK_LBUTTON) || key_down(VK_RBUTTON),
    })
}

/// A button went down since the last call of this (the low bit of `GetAsyncKeyState`, which
/// Windows keeps once for the whole system, so only the pointer poller may read it).
fn clicked_since_last() -> bool {
    // SAFETY: plain queries of the keyboard state.
    unsafe {
        (GetAsyncKeyState(i32::from(VK_LBUTTON.0)) | GetAsyncKeyState(i32::from(VK_RBUTTON.0))) & 1
            != 0
    }
}

type Callback = Box<dyn Fn(PointerEvent) + Send>;

struct Watcher {
    id: u64,
    on_event: Arc<Mutex<Callback>>,
    /// Has not had an event yet: its first one says where the pointer is.
    new: bool,
}

/// The pointer watchers of the process and the one thread that polls for all of them.
struct Hub {
    watchers: Vec<Watcher>,
    next_id: u64,
    /// Counts the polling threads started, so that one being stopped does no more work.
    epoch: u64,
    poller: Option<Poller>,
}

static HUB: Mutex<Hub> = Mutex::new(Hub {
    watchers: Vec::new(),
    next_id: 0,
    epoch: 0,
    poller: None,
});

fn hub() -> MutexGuard<'static, Hub> {
    HUB.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One registration in the hub; dropping it stops the watch, and the thread when it was the last.
struct Registration {
    id: u64,
}

impl PointerWatch for Registration {}

impl Drop for Registration {
    fn drop(&mut self) {
        let stopped = {
            let mut hub = hub();
            hub.watchers.retain(|watcher| watcher.id != self.id);
            if hub.watchers.is_empty() {
                hub.poller.take()
            } else {
                None
            }
        };
        // Joins the thread, which takes the hub's lock, so not while holding it.
        drop(stopped);
    }
}

/// Registers `on_event`, called on thread `toolcrab-pointer` for each change of the cursor:
/// one thread polls for every watcher, fast while the cursor moves or a button is held, slower
/// while it rests, and nothing while a full-screen window covers the island.
pub(crate) fn watch_pointer(
    on_event: Box<dyn Fn(PointerEvent) + Send>,
) -> Result<Box<dyn PointerWatch>> {
    let mut hub = hub();
    hub.next_id += 1;
    let id = hub.next_id;
    hub.watchers.push(Watcher {
        id,
        on_event: Arc::new(Mutex::new(on_event)),
        new: true,
    });
    if hub.poller.is_none() {
        hub.epoch += 1;
        match start_pointer_poller(hub.epoch) {
            Ok(poller) => hub.poller = Some(poller),
            Err(error) => {
                hub.watchers.retain(|watcher| watcher.id != id);
                return Err(error);
            }
        }
    }
    Ok(Box::new(Registration { id }))
}

fn start_pointer_poller(epoch: u64) -> Result<Poller> {
    let mut last: Option<Sample> = None;
    let mut moved_at = Instant::now();
    let _ = clicked_since_last();
    Poller::start("toolcrab-pointer", move || {
        let targets: Vec<(Arc<Mutex<Callback>>, bool)> = {
            let mut hub = hub();
            if hub.epoch != epoch {
                return SLOW_POLL;
            }
            hub.watchers
                .iter_mut()
                .map(|watcher| (watcher.on_event.clone(), std::mem::take(&mut watcher.new)))
                .collect()
        };
        let clicked = clicked_since_last();
        if COVERED.load(Ordering::SeqCst) {
            last = kept_through_cover(last);
            return poll_interval(Duration::MAX, false);
        }
        let Some(now) = sample() else {
            return poll_interval(Duration::MAX, false);
        };
        if pointer_events(last, now, clicked)
            .iter()
            .any(|event| matches!(event, PointerEvent::Moved(..)))
        {
            moved_at = Instant::now();
        }
        for (callback, new) in targets {
            let callback = callback.lock().unwrap_or_else(PoisonError::into_inner);
            for event in events_for_watcher(new, last, now, clicked) {
                let _ = catch_unwind(AssertUnwindSafe(|| callback(event)));
            }
        }
        last = Some(now);
        poll_interval(moved_at.elapsed(), now.pressed)
    })
}

/// What the shell reports, in `ShellState` terms.
fn shell_state() -> ShellState {
    // SAFETY: a plain query.
    match unsafe { SHQueryUserNotificationState() } {
        Ok(QUNS_BUSY) => ShellState::FullScreen,
        Ok(QUNS_RUNNING_D3D_FULL_SCREEN) => ShellState::ExclusiveFullScreen,
        Ok(QUNS_PRESENTATION_MODE) => ShellState::Presenting,
        _ => ShellState::Other,
    }
}

/// Whether the foreground window is on the primary monitor.
fn foreground_on_primary() -> bool {
    // SAFETY: plain queries; a null window gives no monitor.
    let handle = unsafe { MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTONULL) };
    !handle.is_invalid() && monitor(handle).is_some_and(|monitor| monitor.primary)
}

/// Records whether a full-screen window covers the island and applies it to the overlay.
fn cover(covered: bool) {
    COVERED.store(covered, Ordering::SeqCst);
    apply_cover();
}

/// Hides the overlay while `COVERED`, shows it again (without activating it) after; also for an
/// overlay window the state was not applied to yet.
fn apply_cover() {
    let mut applied = APPLIED.lock().unwrap_or_else(PoisonError::into_inner);
    let covered = COVERED.load(Ordering::SeqCst);
    let raw = OVERLAY.load(Ordering::SeqCst);
    let command = cover_command(covered, raw, *applied);
    if raw != 0 {
        *applied = (raw, covered);
    }
    let Some(hide) = command else {
        return;
    };
    let overlay = hwnd(raw);
    let mut owner = 0u32;
    // SAFETY: a plain query; a handle that is gone gives no process.
    unsafe { GetWindowThreadProcessId(overlay, Some(&raw mut owner)) };
    if owner != std::process::id() {
        return;
    }
    let command = if hide { SW_HIDE } else { SW_SHOWNOACTIVATE };
    // SAFETY: an asynchronous request, safe from any thread and for a window that is gone.
    let _ = unsafe { ShowWindowAsync(overlay, command) };
}

/// Polls the monitors (frames, work areas, scales) and the full-screen state on thread
/// `toolcrab-screens`; calls `on_change` there when a monitor changed.
pub(crate) fn watch_screens(on_change: Box<dyn Fn() + Send>) -> Result<Box<dyn ScreenWatch>> {
    let mut last = monitors();
    COVERED.store(false, Ordering::SeqCst);
    let poller = Poller::start("toolcrab-screens", move || {
        cover(covers_island(shell_state(), foreground_on_primary()));
        let now = monitors();
        if now != last {
            last = now;
            on_change();
        }
        SCREEN_POLL
    })?;
    Ok(Box::new(poller))
}
