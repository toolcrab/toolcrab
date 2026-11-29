//! The text caret of the foreground window: the system caret its GUI thread keeps
//! (`GetGUIThreadInfo`), which Win32 edit controls and many classic apps set, and the frame of
//! that thread's focused window. Apps that draw their own caret (browsers, Electron, most UWP
//! apps) keep none, so it is unknown there.

use ::windows::Win32::Foundation::{POINT, RECT};
use ::windows::Win32::Graphics::Gdi::ClientToScreen;
use ::windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use ::windows::Win32::UI::WindowsAndMessaging::{
    GUITHREADINFO, GetForegroundWindow, GetGUIThreadInfo, GetWindowRect, GetWindowThreadProcessId,
};

use super::screens::{PixelRect, primary_scale, to_global};
use crate::Caret;

/// The caret's rect and its focused window's frame in global points at the primary monitor's
/// scale, as `displays` gives them. Any thread: it reads in device pixels for the call and puts
/// the thread's DPI mode back.
pub(crate) fn caret() -> Option<Caret> {
    // SAFETY: plain value; the thread's coordinates become device pixels, as `monitors` reads
    // them on the main thread.
    let before =
        unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let caret = caret_pixels().map(|(caret, field)| {
        let scale = primary_scale(&super::monitors::monitors());
        Caret {
            caret: to_global(caret, scale),
            field: field.map(|field| to_global(field, scale)),
        }
    });
    // SAFETY: plain value; the context this thread had (a failed first call gave null, which
    // this call refuses).
    let _ = unsafe { SetThreadDpiAwarenessContext(before) };
    caret
}

/// The caret of the foreground window's thread and the frame of its focused window, in screen
/// device pixels; `None` without a foreground window or a caret.
fn caret_pixels() -> Option<(PixelRect, Option<PixelRect>)> {
    // SAFETY: takes nothing; the handle may be null.
    let window = unsafe { GetForegroundWindow() };
    if window.is_invalid() {
        return None;
    }
    // SAFETY: a null or gone window gives 0; no process id is asked for.
    let thread = unsafe { GetWindowThreadProcessId(window, None) };
    if thread == 0 {
        return None;
    }
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is a live GUITHREADINFO with its size set.
    unsafe { GetGUIThreadInfo(thread, &raw mut info) }.ok()?;
    if info.hwndCaret.is_invalid() {
        return None;
    }
    let on_screen = |x: i32, y: i32| {
        let mut point = POINT { x, y };
        // SAFETY: `point` is a live POINT; a gone window makes the call fail, not write.
        unsafe { ClientToScreen(info.hwndCaret, &raw mut point) }
            .as_bool()
            .then_some(point)
    };
    let caret = info.rcCaret;
    let (top_left, bottom_right) = (
        on_screen(caret.left, caret.top)?,
        on_screen(caret.right, caret.bottom)?,
    );
    let caret = PixelRect {
        left: top_left.x,
        top: top_left.y,
        right: bottom_right.x,
        bottom: bottom_right.y,
    };
    let field = (!info.hwndFocus.is_invalid())
        .then(|| {
            let mut frame = RECT::default();
            // SAFETY: `frame` is a live RECT; a gone window makes the call fail, not write.
            unsafe { GetWindowRect(info.hwndFocus, &raw mut frame) }.ok()?;
            Some(PixelRect {
                left: frame.left,
                top: frame.top,
                right: frame.right,
                bottom: frame.bottom,
            })
        })
        .flatten();
    Some((caret, field))
}
