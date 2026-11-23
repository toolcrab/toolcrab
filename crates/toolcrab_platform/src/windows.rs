//! Windows backend. The tray icon is a notification-area icon (`Shell_NotifyIconW`) owned by a
//! hidden window on its own thread; the displays come from the monitors' work areas; the
//! hotkeys live on their own thread, a paste is a synthetic Ctrl+V, keep awake is a power
//! request and the island is GPUI's pop-up window made a layered, never-activated overlay. The
//! screen arithmetic, the tray glyph, the tray menu's model, the keys' numbers, the clipboard's
//! formats, the naming of apps, the machine load's arithmetic, the process table's rules, the
//! colour loupe's rules, the settings pages, the media sessions' names, the sound model, the
//! per-app volume's rules and the overlay's rules are plain Rust, so they build and are tested on
//! every OS; `shell`, `monitors`, `hotkeys`, `paste`, `clipboard`, `apps`, `imaging`, `awake`,
//! `sampler`, `processes`, `autostart`, `color`, `audio`, `audio_boost`, `overlay` and
//! `console` (its Win32 half) talk to Win32, `media` to WinRT.

pub mod app_names;
#[cfg(target_os = "windows")]
pub(crate) mod apps;
#[cfg(target_os = "windows")]
pub(crate) mod audio;
#[cfg(target_os = "windows")]
mod audio_boost;
pub mod audio_model;
#[cfg(target_os = "windows")]
pub(crate) mod autostart;
#[cfg(target_os = "windows")]
pub(crate) mod awake;
#[cfg(target_os = "windows")]
pub(crate) mod clipboard;
#[cfg(target_os = "windows")]
pub(crate) mod color;
pub mod console;
pub mod formats;
pub mod glyph;
#[cfg(target_os = "windows")]
pub(crate) mod hotkeys;
#[cfg(target_os = "windows")]
mod imaging;
pub mod keys;
pub mod load;
pub mod loupe;
#[cfg(target_os = "windows")]
pub(crate) mod media;
pub mod media_names;
pub mod menu;
#[cfg(target_os = "windows")]
pub(crate) mod monitors;
#[cfg(target_os = "windows")]
pub(crate) mod overlay;
pub mod overlay_model;
#[cfg(target_os = "windows")]
pub(crate) mod paste;
pub mod process_table;
#[cfg(target_os = "windows")]
pub(crate) mod processes;
pub mod run_key;
#[cfg(target_os = "windows")]
pub(crate) mod sampler;
pub mod screens;
pub mod session_model;
pub mod settings;
#[cfg(target_os = "windows")]
pub(crate) mod shell;

/// How long the popover may be without focus before it counts as lost: pressing the tray icon
/// activates the taskbar, and the click that follows on release must find the popover still
/// open to close it rather than open it again.
pub const FOCUS_LOSS_GRACE: std::time::Duration = std::time::Duration::from_millis(300);

/// The clipboard watch and the app a copy came from: always there, but never in a test build
/// (this crate's tests or feature `test-support`), so no test reads or replaces the user's
/// clipboard or asks about its windows and processes.
#[cfg(target_os = "windows")]
pub(crate) fn clipboard_support() -> crate::Support {
    if cfg!(any(test, feature = "test-support")) {
        crate::Support::Absent
    } else {
        crate::Support::Available
    }
}

/// Opens `url` (a web page or a `ms-settings:` page) with the program the user set for it.
/// Waits up to about 2 s for the shell's answer; past that the shell is still opening it and
/// this returns `Ok`.
#[cfg(target_os = "windows")]
pub(crate) fn open_url(url: &str) -> anyhow::Result<()> {
    use std::sync::mpsc;
    use std::time::Duration;
    let (sender, receiver) = mpsc::channel();
    let target = url.to_owned();
    // `ShellExecuteExW` pumps window messages, which on the UI thread re-enters GPUI's window
    // procedure while it is borrowed (a panic there aborts the app), so it runs on its own thread.
    std::thread::Builder::new()
        .name("toolcrab-open".into())
        .spawn(move || {
            let _ = sender.send(shell_open(&target));
        })
        .map_err(|error| anyhow::anyhow!("could not start opening {url}: {error}"))?;
    match receiver.recv_timeout(Duration::from_secs(2)) {
        Ok(result) => result,
        Err(_) => Ok(()),
    }
}

#[cfg(target_os = "windows")]
fn shell_open(url: &str) -> anyhow::Result<()> {
    use ::windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use ::windows::Win32::UI::Shell::{
        SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use ::windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use ::windows::core::{HSTRING, PCWSTR, w};
    // SAFETY: no reserved pointer; a success is balanced by `CoUninitialize` below.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    let target = HSTRING::from(url);
    // NOASYNC: this thread exits right after the call; NO_UI: a missing handler fails fast
    // instead of opening a dialog that would block it.
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("open"),
        lpFile: PCWSTR(target.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: `info` and its strings are live for the call, which keeps no pointer.
    let opened = unsafe { ShellExecuteExW(&mut info) };
    if com.is_ok() {
        // SAFETY: balances the successful `CoInitializeEx` above on this thread.
        unsafe { CoUninitialize() };
    }
    opened.map_err(|error| anyhow::anyhow!("could not open {url}: {error}"))
}
