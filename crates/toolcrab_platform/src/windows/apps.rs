//! Which app a window or the clipboard belongs to, its name and icon, and the running apps. A
//! window names its process, the process its exe; a packaged app's frame names the process of
//! a child window. The name is the exe's version-resource description, the icon the exe's own.
//! No window or process is asked about in a test build. The rules live in `app_names`.

use std::collections::HashMap;

use ::windows::Win32::Foundation::{HANDLE, HWND, LPARAM, MAX_PATH, S_OK};
use ::windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use ::windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, GetDIBits, GetObjectW,
    HBITMAP, HDC, ReleaseDC,
};
use ::windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, GetLongPathNameW, VerQueryValueW,
};
use ::windows::Win32::System::DataExchange::GetClipboardOwner;
use ::windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use ::windows::Win32::UI::Shell::SHDefExtractIconW;
use ::windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GW_OWNER, GWL_EXSTYLE, GetForegroundWindow, GetIconInfo,
    GetWindow, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowThreadProcessId, HICON, ICONINFO,
    IsIconic, IsWindowVisible, SW_RESTORE, SetForegroundWindow, ShowWindow, WS_EX_TOOLWINDOW,
};
use ::windows::core::{BOOL, HSTRING, Owned, PWSTR};

use super::app_names::{self, DEFAULT_TRANSLATION, Role};
use super::formats::Bgra;
use super::imaging;
use crate::{AppId, AppIdKind, AppInfo, InstalledApp, Pid};

/// The longest path `QueryFullProcessImageNameW` gives, in UTF-16 units.
const MAX_PATH_UNITS: usize = 32_768;
/// The largest icon side asked for; `SHDefExtractIconW` takes the size in 16 bits.
pub(super) const MAX_ICON_SIDE: u32 = 256;

/// Whether apps may be asked about: never in a test build, like the clipboard they name.
fn usable() -> bool {
    crate::capabilities().source_app.usable()
}

/// The app that owns the clipboard now; `None` when no window owns it, or Toolcrab or a broker
/// does (the copy then goes by the app in front).
pub(crate) fn clipboard_owner() -> Option<AppId> {
    if !usable() {
        return None;
    }
    // SAFETY: takes no arguments.
    let owner = unsafe { GetClipboardOwner() }.ok()?;
    app_names::app_id(&window_app(owner)?.1)
}

/// The app of the window in front; `None` for Toolcrab, a broker or no window.
pub(crate) fn frontmost_app() -> Option<AppId> {
    if !usable() {
        return None;
    }
    // SAFETY: takes no arguments.
    let window = unsafe { GetForegroundWindow() };
    if window.is_invalid() {
        return None;
    }
    app_names::app_id(&window_app(window)?.1)
}

/// Makes the topmost taskbar window of `app` the foreground window, restored when minimized.
/// Windows grants it while Toolcrab has the foreground (the user clicked into it).
pub(crate) fn activate_app(app: &AppId) -> anyhow::Result<()> {
    if !usable() {
        return Err(crate::Unsupported("bringing another app to the front").into());
    }
    let window = top_level_windows()
        .into_iter()
        .filter(|window| is_app_window(*window))
        .find(|window| {
            window_app(*window)
                .and_then(|(_, exe)| app_names::app_id(&exe))
                .as_ref()
                == Some(app)
        })
        .ok_or_else(|| anyhow::anyhow!("{app} has no open window"))?;
    // SAFETY: requests about a window that may be gone, which Windows then refuses.
    unsafe {
        if IsIconic(window).as_bool() {
            let _ = ShowWindow(window, SW_RESTORE);
        }
        anyhow::ensure!(
            SetForegroundWindow(window).as_bool(),
            "Windows kept another window in the foreground"
        );
    }
    Ok(())
}

/// The apps with a top-level window on the taskbar; a process this user cannot open is left
/// out.
pub(crate) fn running_apps() -> Vec<AppInfo> {
    if !usable() {
        return Vec::new();
    }
    let mut names: HashMap<String, Option<String>> = HashMap::new();
    let apps = top_level_windows()
        .into_iter()
        .filter(|window| is_app_window(*window))
        .filter_map(window_app)
        .filter_map(|(pid, exe)| {
            let app_id = app_names::app_id(&exe)?;
            let name = names
                .entry(app_id.value.clone())
                .or_insert_with(|| app_names::display_name(description(&exe).as_deref(), &exe))
                .clone()?;
            Some(AppInfo {
                pid: Pid(pid),
                app_id: Some(app_id),
                name,
            })
        });
    crate::unique_apps(apps)
}

/// The app process `pid` runs, by its exe; `None` for Toolcrab, a broker or a process this user
/// cannot open.
pub(crate) fn owning_app(pid: Pid) -> Option<AppInfo> {
    if !usable() {
        return None;
    }
    let exe = exe_path(pid.0)?;
    if app_names::role(pid.0, &exe, std::process::id()) != Role::App {
        return None;
    }
    Some(AppInfo {
        pid,
        app_id: Some(app_names::app_id(&exe)?),
        name: app_names::display_name(description(&exe).as_deref(), &exe)?,
    })
}

/// The exe or the Start menu entry `app` names: its name and its icon about `pixels` wide;
/// `None` for another kind of id, a missing file or a missing entry.
pub(crate) fn installed_app(app: &AppId, pixels: u32) -> Option<InstalledApp> {
    if app.kind == AppIdKind::Aumid {
        return super::app_list::installed_app(app, pixels);
    }
    if app.kind != AppIdKind::Exe || !usable() || !std::path::Path::new(&app.value).is_file() {
        return None;
    }
    let exe = app.value.as_str();
    Some(InstalledApp {
        name: app_names::display_name(description(exe).as_deref(), exe)?,
        icon_png: icon_png(exe, pixels),
    })
}

/// Every top-level window, in z-order.
pub(super) fn top_level_windows() -> Vec<HWND> {
    let mut windows: Vec<HWND> = Vec::new();
    // SAFETY: `collect` only pushes onto `windows`, which outlives the call.
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(&raw mut windows as isize)) };
    windows
}

/// Called by `EnumWindows` for each top-level window; `windows` is the `Vec<HWND>` to fill.
unsafe extern "system" fn collect(window: HWND, windows: LPARAM) -> BOOL {
    // SAFETY: `top_level_windows` passes a pointer to its live `Vec<HWND>` and holds no other
    // borrow.
    let windows = unsafe { &mut *(windows.0 as *mut Vec<HWND>) };
    windows.push(window);
    BOOL(1)
}

/// A window the taskbar shows: visible, titled, unowned, not a tool window, not cloaked (on
/// another desktop or a suspended app's frame).
fn is_app_window(window: HWND) -> bool {
    // SAFETY: each call takes a window handle, which may be gone (then it answers no).
    let shown = unsafe {
        IsWindowVisible(window).as_bool()
            && GetWindowTextLengthW(window) > 0
            && GetWindow(window, GW_OWNER).is_err()
            && GetWindowLongPtrW(window, GWL_EXSTYLE) & WS_EX_TOOLWINDOW.0 as isize == 0
    };
    shown && !cloaked(window)
}

/// Whether `window` is cloaked: on another desktop, or a suspended app's frame.
pub(super) fn cloaked(window: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: the attribute is a `u32` written into the live local.
    let asked = unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
    };
    asked.is_ok() && cloaked != 0
}

/// The pid and exe of the app behind `window`; `None` when it is Toolcrab, a broker or gone.
fn window_app(window: HWND) -> Option<(u32, String)> {
    let own = std::process::id();
    let pid = window_pid(window);
    let exe = exe_path(pid)?;
    match app_names::role(pid, &exe, own) {
        Role::App => Some((pid, exe)),
        Role::NotAnApp => None,
        Role::FrameHost => {
            let children: Vec<(u32, Role)> = child_pids(window)
                .into_iter()
                .map(|child| {
                    let role = exe_path(child)
                        .map_or(Role::NotAnApp, |exe| app_names::role(child, &exe, own));
                    (child, role)
                })
                .collect();
            let hosted = app_names::hosted_app(&children)?;
            Some((hosted, exe_path(hosted)?))
        }
    }
}

/// The process of `window`; 0 once it is gone.
pub(super) fn window_pid(window: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: the pid pointer is to a live local.
    unsafe { GetWindowThreadProcessId(window, Some(&raw mut pid)) };
    pid
}

/// The processes of the child windows of `frame`, each once, in window order.
pub(super) fn child_pids(frame: HWND) -> Vec<u32> {
    let mut pids: Vec<u32> = Vec::new();
    // SAFETY: `child_pid` only pushes onto `pids`, which outlives the call.
    let _ =
        unsafe { EnumChildWindows(Some(frame), Some(child_pid), LPARAM(&raw mut pids as isize)) };
    pids
}

/// Called by `EnumChildWindows` for each child window; `pids` is the `Vec<u32>` to fill.
unsafe extern "system" fn child_pid(child: HWND, pids: LPARAM) -> BOOL {
    // SAFETY: `child_pids` passes a pointer to its live `Vec<u32>` and holds no other borrow.
    let pids = unsafe { &mut *(pids.0 as *mut Vec<u32>) };
    let pid = window_pid(child);
    if !pids.contains(&pid) {
        pids.push(pid);
    }
    BOOL(1)
}

/// Whether process `pid` still runs; false too when it cannot be opened.
pub(super) fn process_runs(pid: u32) -> bool {
    // SAFETY: plain values; the handle is closed by `Owned` when dropped.
    unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
        .is_ok_and(|process| super::processes::running(*unsafe { Owned::new(process) }))
}

/// The full path of the exe process `pid` runs; `None` for a process this user cannot open.
pub(super) fn exe_path(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    // SAFETY: plain values; the handle is closed by `Owned` when dropped.
    let process =
        unsafe { Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?) };
    image_path(*process).map(long_path)
}

/// The full path of the exe an open process runs (as the system gives it, short parts kept).
pub(super) fn image_path(process: HANDLE) -> Option<String> {
    let mut buffer = vec![0u16; MAX_PATH_UNITS];
    let mut len = MAX_PATH_UNITS as u32;
    // SAFETY: `len` is the buffer's length in UTF-16 units; the call writes at most that.
    unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &raw mut len,
        )
    }
    .ok()?;
    Some(String::from_utf16_lossy(buffer.get(..len as usize)?))
}

/// `path` with its 8.3 short parts spelled out, so one exe gives one `AppId`; `path` itself
/// when the long form cannot be had.
fn long_path(path: String) -> String {
    let short = HSTRING::from(path.as_str());
    let mut buffer = vec![0u16; MAX_PATH as usize];
    for _ in 0..2 {
        // SAFETY: the path is NUL-terminated; the call writes at most `buffer.len()` units.
        let len = unsafe { GetLongPathNameW(&short, Some(&mut buffer)) } as usize;
        if len == 0 {
            break;
        }
        if len < buffer.len() {
            return String::from_utf16_lossy(&buffer[..len]);
        }
        // Too small: `len` is the size needed, its NUL included.
        buffer.resize(len, 0);
    }
    path
}

/// The description in the version resource of `exe`: in its first language, else US English.
fn description(exe: &str) -> Option<String> {
    let path = HSTRING::from(exe);
    // SAFETY: the path is NUL-terminated and outlives the call.
    let size = unsafe { GetFileVersionInfoSizeW(&path, None) };
    if size == 0 {
        return None;
    }
    let mut block = vec![0u8; size as usize];
    // SAFETY: `block` holds the `size` bytes the call writes at most.
    unsafe { GetFileVersionInfoW(&path, None, size, block.as_mut_ptr().cast()) }.ok()?;
    let first = query(&block, r"\VarFileInfo\Translation", 1)
        .and_then(app_names::first_translation)
        .unwrap_or(DEFAULT_TRANSLATION);
    let text = query(&block, &app_names::description_key(first), 2).or_else(|| {
        (first != DEFAULT_TRANSLATION)
            .then(|| query(&block, &app_names::description_key(DEFAULT_TRANSLATION), 2))
            .flatten()
    })?;
    let units: Vec<u16> = text
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    Some(app_names::text_until_nul(&units))
}

/// The value at `key` in the version resource `block`, `unit` bytes per counted element (1 for
/// binary values, 2 for strings); `None` when it is missing or not inside `block`.
fn query<'a>(block: &'a [u8], key: &str, unit: usize) -> Option<&'a [u8]> {
    let key = HSTRING::from(key);
    let mut value = std::ptr::null_mut();
    let mut len = 0u32;
    // SAFETY: `block` is a whole version resource; the out pointers are to live locals.
    let found =
        unsafe { VerQueryValueW(block.as_ptr().cast(), &key, &raw mut value, &raw mut len) };
    let bytes = (len as usize).checked_mul(unit)?;
    let offset = (value as usize).checked_sub(block.as_ptr() as usize)?;
    if !found.as_bool() || value.is_null() || offset.checked_add(bytes)? > block.len() {
        return None;
    }
    block.get(offset..offset + bytes)
}

/// The icon of `exe` as PNG, `pixels` wide (the system scales the nearest size it has).
fn icon_png(exe: &str, pixels: u32) -> Option<Vec<u8>> {
    let side = pixels.clamp(1, MAX_ICON_SIDE);
    let mut icon = HICON::default();
    // SAFETY: the path outlives the call, which writes one large icon into the live local.
    let result =
        unsafe { SHDefExtractIconW(&HSTRING::from(exe), 0, 0, Some(&raw mut icon), None, side) };
    if result != S_OK || icon.is_invalid() {
        return None;
    }
    // SAFETY: the icon is this call's; `Owned` destroys it once.
    let icon = unsafe { Owned::new(icon) };
    png(&icon_pixels(*icon)?)
}

/// `image` as PNG; `None`, with a line in the log, when it cannot be written.
pub(super) fn png(image: &Bgra) -> Option<Vec<u8>> {
    imaging::png_of_pixels(image)
        .inspect_err(|error| log::warn!("an app icon is not shown: {error:#}"))
        .ok()
}

/// The pixels of a colour `icon`, with the alpha of its mask when it has none of its own.
fn icon_pixels(icon: HICON) -> Option<Bgra> {
    let mut info = ICONINFO::default();
    // SAFETY: the call fills the live local.
    unsafe { GetIconInfo(icon, &raw mut info) }.ok()?;
    // SAFETY: GetIconInfo made both bitmaps for the caller; `Owned` deletes each once.
    let (color, mask) = unsafe { (Owned::new(info.hbmColor), Owned::new(info.hbmMask)) };
    if color.is_invalid() {
        return None;
    }
    bitmap_pixels(*color, Some(*mask))
}

/// The pixels of `color`; when it has no alpha, `mask` says which show, and all do without one.
pub(super) fn bitmap_pixels(color: HBITMAP, mask: Option<HBITMAP>) -> Option<Bgra> {
    let (width, height) = bitmap_size(color)?;
    let screen = ScreenDc::new()?;
    let mut pixels = bits(screen.0, color, width, height)?;
    let mask = mask
        .and_then(|mask| bits(screen.0, mask, width, height))
        .unwrap_or_default();
    app_names::fill_alpha(&mut pixels, &mask);
    Some(Bgra {
        width,
        height,
        pixels,
    })
}

/// The width and height of `bitmap`, at most `MAX_ICON_SIDE` each.
fn bitmap_size(bitmap: HBITMAP) -> Option<(u32, u32)> {
    let mut found = BITMAP::default();
    // SAFETY: the call writes at most `size_of::<BITMAP>()` bytes into the live local.
    let written = unsafe {
        GetObjectW(
            bitmap.into(),
            size_of::<BITMAP>() as i32,
            Some((&raw mut found).cast()),
        )
    };
    let side = |value: i32| {
        u32::try_from(value)
            .ok()
            .filter(|side| (1..=MAX_ICON_SIDE).contains(side))
    };
    (written > 0).then_some(())?;
    Some((side(found.bmWidth)?, side(found.bmHeight)?))
}

/// The pixels of `bitmap` as top-down 32-bit BGRA.
fn bits(dc: HDC, bitmap: HBITMAP, width: u32, height: u32) -> Option<Vec<u8>> {
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    // SAFETY: `pixels` holds the `height` rows of 32-bit pixels `info` describes; the bitmap is
    // selected into no device context.
    let lines = unsafe {
        GetDIBits(
            dc,
            bitmap,
            0,
            height,
            Some(pixels.as_mut_ptr().cast()),
            &raw mut info,
            DIB_RGB_COLORS,
        )
    };
    (lines == height as i32).then_some(pixels)
}

/// The screen's device context, released when dropped.
struct ScreenDc(HDC);

impl ScreenDc {
    fn new() -> Option<Self> {
        // SAFETY: no window asks for the whole screen's context; `drop` releases it.
        let dc = unsafe { GetDC(None) };
        (!dc.is_invalid()).then(|| Self(dc))
    }
}

impl Drop for ScreenDc {
    fn drop(&mut self) {
        // SAFETY: got from `GetDC(None)` in `new` and released once.
        unsafe { ReleaseDC(None, self.0) };
    }
}
