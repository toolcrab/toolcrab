//! The colour pick on the `toolcrab-color` thread: low-level mouse and keyboard hooks feed the
//! `loupe` rules, a topmost click-through window beside the pointer shows the magnified screen,
//! and the click's pixel is read with `GetPixel`. The hooks, the window and the device contexts
//! are owned by `run`, so every way out of it removes them before the callback runs.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ::windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use ::windows::Win32::Graphics::Gdi::{
    BLACK_BRUSH, BitBlt, COLORONCOLOR, CreateCompatibleBitmap, CreateCompatibleDC, DKGRAY_BRUSH,
    DeleteDC, DeleteObject, FrameRect, GET_STOCK_OBJECT_FLAGS, GetDC, GetPixel, GetStockObject,
    HBITMAP, HBRUSH, HDC, HGDIOBJ, MONITOR_DEFAULTTONEAREST, MonitorFromPoint, ReleaseDC, SRCCOPY,
    SelectObject, SetStretchBltMode, StretchBlt, WHITE_BRUSH,
};
use ::windows::Win32::System::LibraryLoader::GetModuleHandleW;
use ::windows::Win32::System::Threading::GetCurrentThreadId;
use ::windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use ::windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON,
};
use ::windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetMessageW, GetSystemMetrics, HC_ACTION, HHOOK, HOOKPROC, HWND_TOPMOST, KBDLLHOOKSTRUCT,
    KillTimer, LWA_ALPHA, MSG, PM_NOREMOVE, PeekMessageW, PostQuitMessage, PostThreadMessageW,
    RegisterClassW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_SWAPBUTTON, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetLayeredWindowAttributes,
    SetTimer, SetWindowDisplayAffinity, SetWindowPos, SetWindowsHookExW, ShowWindow,
    UnhookWindowsHookEx, UnregisterClassW, WDA_EXCLUDEFROMCAPTURE, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WINDOWS_HOOK_ID, WM_APP, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use ::windows::core::{PCWSTR, w};
use anyhow::{Context, Result, anyhow, bail};

use super::loupe::{self, Action, Event, Magnified, Picker, Pressed};
use super::screens::PixelRect;
use crate::{OnColorPicked, Support};

const REPAINT: u32 = WM_APP;
const PICK: u32 = WM_APP + 1;
const CANCEL: u32 = WM_APP + 2;
const CLASS: PCWSTR = w!("ToolcrabLoupe");
/// How often the timer polls the keys and buttons, for when a hook is gone.
const POLL_MS: u32 = 100;
/// How long a finished pick waits for a swallowed button's release before it lets go.
const RELEASE_WAIT: Duration = Duration::from_secs(1);

/// Set while a pick runs: two pairs of hooks would each swallow half of the clicks.
static RUNNING: AtomicBool = AtomicBool::new(false);

/// Always there, but never in a test build (this crate's tests or feature `test-support`), so
/// no test hooks the user's mouse and keyboard or reads the screen.
pub(crate) fn support() -> Support {
    if cfg!(any(test, feature = "test-support")) {
        Support::Absent
    } else {
        Support::Available
    }
}

pub(crate) fn pick_color(on_done: OnColorPicked) -> Result<()> {
    if !support().usable() {
        return Err(crate::Unsupported("picking a colour").into());
    }
    if RUNNING.swap(true, Ordering::AcqRel) {
        bail!("a colour pick is already running");
    }
    let spawned = std::thread::Builder::new()
        .name("toolcrab-color".into())
        .spawn(move || {
            let answer = std::panic::catch_unwind(run);
            RUNNING.store(false, Ordering::Release);
            let colour = match answer {
                Ok(Ok(colour)) => colour,
                Ok(Err(error)) => {
                    eprintln!("toolcrab: the colour picker failed: {error:#}");
                    None
                }
                Err(_) => {
                    eprintln!("toolcrab: the colour picker stopped");
                    None
                }
            };
            on_done(colour);
        });
    if let Err(error) = spawned {
        RUNNING.store(false, Ordering::Release);
        return Err(error).context("cannot start the colour picker thread");
    }
    Ok(())
}

/// The pick: the picked colour, `None` on cancel. Its locals undo themselves in reverse order,
/// so the hooks go first, on a return, an error or a panic alike.
fn run() -> Result<Option<[f64; 3]>> {
    // SAFETY: plain value; makes this thread's coordinates and screen reads device pixels.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let mut message = MSG::default();
    // SAFETY: `message` is a live MSG; this makes the thread's queue exist before the hooks
    // post to it.
    let _ = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE) };
    let _session = Session::start();
    let screen = ScreenDc::get()?;
    let _class = OwnedClass::register()?;
    let window = Loupe::new()?;
    let _mouse = Hook::install(WH_MOUSE_LL, Some(mouse_hook))?;
    let _keys = Hook::install(WH_KEYBOARD_LL, Some(key_hook))?;
    let _timer = Timer::start()?;
    window.follow(&screen)?;
    poll();

    // The answer once decided, and when to stop waiting for a swallowed button's release.
    let mut done: Option<(Result<Option<[f64; 3]>>, Instant)> = None;
    loop {
        // SAFETY: `message` is a live MSG.
        match unsafe { GetMessageW(&mut message, None, 0, 0) }.0 {
            -1 => bail!(
                "the colour picker's message loop failed: {}",
                ::windows::core::Error::from_thread()
            ),
            0 => return done.map_or(Ok(None), |(answer, _)| answer),
            _ => {}
        }
        match message.message {
            REPAINT => {
                SESSION.with_borrow_mut(|session| {
                    if let Some(session) = session {
                        session.repaint_posted = false;
                    }
                });
                if let Err(error) = window.follow(&screen) {
                    eprintln!("toolcrab: the colour loupe could not draw: {error:#}");
                }
            }
            WM_TIMER => poll(),
            PICK | CANCEL if done.is_none() => {
                let answer = if message.message == PICK {
                    pixel_at_pointer(&screen).map(Some)
                } else {
                    Ok(None)
                };
                window.hide();
                done = Some((answer, Instant::now() + RELEASE_WAIT));
            }
            _ => {
                // SAFETY: a message this thread's queue gave, for its own window.
                unsafe { DispatchMessageW(&message) };
            }
        }
        // The hooks stay until the release of a swallowed press is swallowed too.
        if let Some((answer, _)) = done.take_if(|(_, until)| !holding() || Instant::now() >= *until)
        {
            return answer;
        }
    }
}

/// Feeds the keys and buttons held now to the picker; what a hook saw already changes nothing.
fn poll() {
    let down = |key: VIRTUAL_KEY| {
        // SAFETY: plain value; the high bit is "down".
        let state = unsafe { GetAsyncKeyState(i32::from(key.0)) };
        state < 0
    };
    let now = Pressed {
        left: down(VK_LBUTTON),
        right: down(VK_RBUTTON),
        escape: down(VK_ESCAPE),
    };
    SESSION.with_borrow_mut(|session| {
        if let Some(session) = session {
            for event in session.picker.poll(now) {
                session.handle(event);
            }
        }
    });
}

fn holding() -> bool {
    SESSION.with_borrow(|session| {
        session
            .as_ref()
            .is_some_and(|session| session.picker.holding())
    })
}

/// A thread timer that wakes the loop to `poll`, killed when dropped.
struct Timer(usize);

impl Timer {
    fn start() -> Result<Self> {
        // SAFETY: no window and no callback: WM_TIMER goes to this thread's queue.
        let id = unsafe { SetTimer(None, 0, POLL_MS, None) };
        if id == 0 {
            bail!(
                "cannot start the colour picker's timer: {}",
                ::windows::core::Error::from_thread()
            );
        }
        Ok(Self(id))
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        // SAFETY: the id `SetTimer` gave this thread, killed once.
        let _ = unsafe { KillTimer(None, self.0) };
    }
}

fn pixel_at_pointer(screen: &ScreenDc) -> Result<[f64; 3]> {
    let pointer = pointer()?;
    // SAFETY: a live screen DC; a point outside the screen gives CLR_INVALID.
    let colorref = unsafe { GetPixel(screen.0, pointer.x, pointer.y) };
    loupe::srgb(colorref.0).ok_or_else(|| anyhow!("no colour at {},{}", pointer.x, pointer.y))
}

fn pointer() -> Result<POINT> {
    let mut pointer = POINT::default();
    // SAFETY: `pointer` is a live POINT.
    unsafe { GetCursorPos(&mut pointer) }.context("cannot read the pointer position")?;
    Ok(pointer)
}

fn virtual_screen() -> PixelRect {
    // SAFETY: plain metric queries.
    let (left, top, width, height) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    PixelRect {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}

/// What the hooks share with the loop; they run on this thread, inside `GetMessageW`.
struct Session {
    picker: Picker,
    thread: u32,
    repaint_posted: bool,
}

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
}

impl Session {
    /// Starts the session of this thread; it ends when the returned guard drops.
    fn start() -> SessionGuard {
        // SAFETY: takes nothing, returns this thread's id.
        let thread = unsafe { GetCurrentThreadId() };
        SESSION.set(Some(Session {
            picker: Picker::default(),
            thread,
            repaint_posted: false,
        }));
        SessionGuard
    }

    /// Runs `event` through the rules and posts what follows; true when it is swallowed.
    fn handle(&mut self, event: Event) -> bool {
        // Hooks and `GetAsyncKeyState` both report physical buttons.
        // SAFETY: plain metric query.
        let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
        let step = self.picker.step(loupe::logical(event, swapped));
        let message = match step.action {
            Action::None => None,
            Action::Repaint if self.repaint_posted => None,
            Action::Repaint => {
                self.repaint_posted = true;
                Some(REPAINT)
            }
            Action::Pick => Some(PICK),
            Action::Cancel => Some(CANCEL),
        };
        if let Some(message) = message {
            // SAFETY: plain values, to this thread's own queue.
            let posted = unsafe { PostThreadMessageW(self.thread, message, WPARAM(0), LPARAM(0)) };
            if posted.is_err() && message != REPAINT {
                // A full queue must still end the pick, or the hooks would stay.
                // SAFETY: only flags this thread's loop to end.
                unsafe { PostQuitMessage(0) };
            }
        }
        step.swallow
    }
}

struct SessionGuard;

impl Drop for SessionGuard {
    fn drop(&mut self) {
        SESSION.set(None);
    }
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let event = match wparam.0 as u32 {
        WM_MOUSEMOVE => Some(Event::Moved),
        WM_LBUTTONDOWN => Some(Event::LeftDown),
        WM_LBUTTONUP => Some(Event::LeftUp),
        WM_RBUTTONDOWN => Some(Event::RightDown),
        WM_RBUTTONUP => Some(Event::RightUp),
        _ => None,
    };
    hooked(code, event, wparam, lparam)
}

unsafe extern "system" fn key_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let event = (code == HC_ACTION as i32).then(|| {
        // SAFETY: for HC_ACTION `lparam` points to a KBDLLHOOKSTRUCT alive during the call.
        let key = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let pressed = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        if pressed && key.vkCode == u32::from(VK_ESCAPE.0) {
            Event::Escape
        } else {
            Event::OtherKey
        }
    });
    hooked(code, event, wparam, lparam)
}

/// Swallows the event (returns 1) or hands it to the next hook. Kept short: Windows drops a
/// low-level hook that answers too slowly.
fn hooked(code: i32, event: Option<Event>, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32
        && let Some(event) = event
    {
        let swallow = SESSION.with(|session| {
            session
                .try_borrow_mut()
                .ok()
                .and_then(|mut session| session.as_mut().map(|session| session.handle(event)))
                .unwrap_or(false)
        });
        if swallow {
            return LRESULT(1);
        }
    }
    // SAFETY: passes the event on unchanged.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// A low-level hook of this thread, removed when dropped.
struct Hook(HHOOK);

impl Hook {
    fn install(kind: WINDOWS_HOOK_ID, procedure: HOOKPROC) -> Result<Self> {
        // SAFETY: a procedure that lives as long as the program; a low-level hook is called on
        // this thread (thread id 0: every thread's input).
        let hook = unsafe { SetWindowsHookExW(kind, procedure, Some(instance()?), 0) }
            .with_context(|| format!("cannot hook the input ({})", kind.0))?;
        Ok(Self(hook))
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: the hook was installed by this thread and is removed once.
        let _ = unsafe { UnhookWindowsHookEx(self.0) };
    }
}

/// The screen's device context, released when dropped.
struct ScreenDc(HDC);

impl ScreenDc {
    fn get() -> Result<Self> {
        // SAFETY: no window: the whole screen.
        let dc = unsafe { GetDC(None) };
        if dc.is_invalid() {
            bail!("cannot read the screen");
        }
        Ok(Self(dc))
    }
}

impl Drop for ScreenDc {
    fn drop(&mut self) {
        // SAFETY: got from `GetDC(None)` and released once.
        let _ = unsafe { ReleaseDC(None, self.0) };
    }
}

fn instance() -> Result<HINSTANCE> {
    // SAFETY: the handle of this program's own module.
    let module = unsafe { GetModuleHandleW(None) }.context("no module handle")?;
    Ok(module.into())
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: the default handling of a message this window got.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

/// The loupe window's class, unregistered when dropped.
struct OwnedClass;

impl OwnedClass {
    fn register() -> Result<Self> {
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance()?,
            lpszClassName: CLASS,
            ..Default::default()
        };
        // SAFETY: `class` names a static class name and a live window procedure.
        if unsafe { RegisterClassW(&class) } == 0 {
            bail!(
                "cannot register the loupe window class: {}",
                ::windows::core::Error::from_thread()
            );
        }
        Ok(Self)
    }
}

impl Drop for OwnedClass {
    fn drop(&mut self) {
        // SAFETY: its window is destroyed by now.
        let _ = unsafe { UnregisterClassW(CLASS, instance().ok()) };
    }
}

/// The loupe: topmost, click-through, never activated; destroyed when dropped.
struct Loupe(HWND);

impl Loupe {
    fn new() -> Result<Self> {
        // SAFETY: the class is registered on this thread; the window is shown by `follow`.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOPMOST,
                CLASS,
                w!("Toolcrab loupe"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance()?),
                None,
            )
        }
        .context("cannot create the loupe window")?;
        let window = Self(hwnd);
        // SAFETY: a live window of this thread; opaque, so the layered window shows its pixels.
        unsafe { SetLayeredWindowAttributes(hwnd, Default::default(), 255, LWA_ALPHA) }
            .context("cannot make the loupe visible")?;
        // Before Windows 10 2004 this fails; the loupe then still never covers its source.
        // SAFETY: a live window of this thread.
        let _ = unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) };
        Ok(window)
    }

    fn hide(&self) {
        // SAFETY: a live window of this thread.
        let _ = unsafe { ShowWindow(self.0, SW_HIDE) };
    }

    /// Moves the loupe beside the pointer and draws what is under the pointer.
    fn follow(&self, screen: &ScreenDc) -> Result<()> {
        let pointer = pointer()?;
        // SAFETY: plain values; always gives a monitor.
        let handle = unsafe { MonitorFromPoint(pointer, MONITOR_DEFAULTTONEAREST) };
        let monitor = super::monitors::monitor(handle).context("no monitor at the pointer")?;
        let zoom = loupe::zoom(monitor.dpi);
        let size = zoom * loupe::SPAN;
        let at = (pointer.x, pointer.y);
        let (x, y) = loupe::place(at, monitor.work, size, loupe::gap(monitor.dpi));
        // SAFETY: a live window of this thread; plain values.
        unsafe {
            SetWindowPos(
                self.0,
                Some(HWND_TOPMOST),
                x,
                y,
                size,
                size,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
        }
        .context("cannot move the loupe")?;
        self.draw(screen, &loupe::magnified(at, virtual_screen()), size, zoom)
    }

    fn draw(&self, screen: &ScreenDc, shown: &Magnified, size: i32, zoom: i32) -> Result<()> {
        let window = WindowDc::get(self.0)?;
        let canvas = Canvas::new(window.dc, size)?;
        let source = shown.source;
        let (width, height) = (source.right - source.left, source.bottom - source.top);
        let (column, row) = shown.marker;
        let cell = RECT {
            left: column * zoom,
            top: row * zoom,
            right: (column + 1) * zoom,
            bottom: (row + 1) * zoom,
        };
        let around = RECT {
            left: cell.left - 1,
            top: cell.top - 1,
            right: cell.right + 1,
            bottom: cell.bottom + 1,
        };
        let border = RECT {
            left: 0,
            top: 0,
            right: size,
            bottom: size,
        };
        // SAFETY: both DCs are live for the block; the stock brushes are never deleted.
        unsafe {
            SetStretchBltMode(canvas.dc, COLORONCOLOR);
            StretchBlt(
                canvas.dc,
                0,
                0,
                width * zoom,
                height * zoom,
                Some(screen.0),
                source.left,
                source.top,
                width,
                height,
                SRCCOPY,
            )
            .ok()
            .context("cannot magnify the screen")?;
            FrameRect(canvas.dc, &around, stock_brush(BLACK_BRUSH));
            FrameRect(canvas.dc, &cell, stock_brush(WHITE_BRUSH));
            FrameRect(canvas.dc, &border, stock_brush(DKGRAY_BRUSH));
            BitBlt(window.dc, 0, 0, size, size, Some(canvas.dc), 0, 0, SRCCOPY)
                .context("cannot draw the loupe")?;
        }
        Ok(())
    }
}

impl Drop for Loupe {
    fn drop(&mut self) {
        // SAFETY: fails harmlessly when the window was already destroyed.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

fn stock_brush(kind: GET_STOCK_OBJECT_FLAGS) -> HBRUSH {
    // SAFETY: a stock object: shared, never deleted.
    HBRUSH(unsafe { GetStockObject(kind) }.0)
}

/// A window's device context, released when dropped.
struct WindowDc {
    window: HWND,
    dc: HDC,
}

impl WindowDc {
    fn get(window: HWND) -> Result<Self> {
        // SAFETY: a live window of this thread.
        let dc = unsafe { GetDC(Some(window)) };
        if dc.is_invalid() {
            bail!("cannot draw on the loupe");
        }
        Ok(Self { window, dc })
    }
}

impl Drop for WindowDc {
    fn drop(&mut self) {
        // SAFETY: got from `GetDC(Some(window))` and released once.
        let _ = unsafe { ReleaseDC(Some(self.window), self.dc) };
    }
}

/// An off-screen square to draw the loupe in before it is shown in one copy; freed when dropped.
struct Canvas {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
}

impl Canvas {
    fn new(like: HDC, size: i32) -> Result<Self> {
        // SAFETY: `like` is a live DC; each object made here is freed by `Drop` or below.
        unsafe {
            let dc = CreateCompatibleDC(Some(like));
            if dc.is_invalid() {
                bail!("cannot make the loupe's canvas");
            }
            let bitmap = CreateCompatibleBitmap(like, size, size);
            if bitmap.is_invalid() {
                let _ = DeleteDC(dc);
                bail!("cannot make the loupe's bitmap");
            }
            let previous = SelectObject(dc, bitmap.into());
            Ok(Self {
                dc,
                bitmap,
                previous,
            })
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: puts back the DC's first bitmap, then frees what `new` made, once.
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}
