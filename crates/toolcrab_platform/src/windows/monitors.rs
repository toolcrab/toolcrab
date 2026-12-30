//! The monitors' frames, work areas and scales from Win32.

use ::windows::Win32::Foundation::{LPARAM, POINT, RECT};
use ::windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
    MonitorFromPoint,
};
use ::windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor,
    MDT_EFFECTIVE_DPI, SetThreadDpiAwarenessContext,
};
use ::windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use ::windows::core::BOOL;

use super::screens::{Monitor, PixelRect};

/// This thread's coordinates in device pixels while it lives, as [`monitors()`] reads them.
pub(crate) struct Pixels(DPI_AWARENESS_CONTEXT);

impl Pixels {
    pub(crate) fn start() -> Self {
        // SAFETY: plain value; the context this thread had is put back on drop.
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for Pixels {
    fn drop(&mut self) {
        // SAFETY: plain value; the context this thread had (a failed first call gave null,
        // which this call refuses).
        let _ = unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}

/// Every monitor, as Win32 lists them.
pub(crate) fn monitors() -> Vec<Monitor> {
    let mut handles: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback only runs during the call, while `handles` is alive.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(collect), LPARAM(&raw mut handles as isize));
    }
    handles.into_iter().filter_map(monitor).collect()
}

unsafe extern "system" fn collect(
    monitor: HMONITOR,
    _: HDC,
    _: *mut RECT,
    handles: LPARAM,
) -> BOOL {
    // SAFETY: `monitors` passes a pointer to its live `Vec<HMONITOR>`.
    let handles = unsafe { &mut *(handles.0 as *mut Vec<HMONITOR>) };
    handles.push(monitor);
    true.into()
}

pub(crate) fn monitor(handle: HMONITOR) -> Option<Monitor> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is a MONITORINFO with its size set.
    unsafe { GetMonitorInfoW(handle, &mut info) }
        .as_bool()
        .then(|| Monitor {
            id: handle.0 as u64,
            frame: pixel_rect(info.rcMonitor),
            work: pixel_rect(info.rcWork),
            dpi: dpi(handle),
            primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
        })
}

/// The effective dpi of `monitor`; 0 when Win32 does not say.
fn dpi(monitor: HMONITOR) -> u32 {
    let (mut x, mut y) = (0, 0);
    // SAFETY: both out pointers are live locals.
    match unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) } {
        Ok(()) => x,
        Err(_) => 0,
    }
}

/// The effective dpi of the primary monitor, which holds the notification area.
pub(crate) fn primary_dpi() -> u32 {
    // SAFETY: a plain query; the default makes it return the primary monitor.
    dpi(unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) })
}

pub(crate) fn pixel_rect(rect: RECT) -> PixelRect {
    PixelRect {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    }
}
