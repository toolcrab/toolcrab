//! Windows backend. The tray icon is a notification-area icon (`Shell_NotifyIconW`) owned by a
//! hidden window on its own thread; the displays come from the monitors' work areas; the
//! hotkeys live on their own thread, a paste is a synthetic Ctrl+V and keep awake is a power
//! request. The screen arithmetic, the tray glyph, the tray menu's model, the keys' numbers,
//! the clipboard's formats, the naming of apps, the machine load's arithmetic, the process
//! table's rules, the colour loupe's rules, the settings pages, the media sessions' names and the
//! sound model are plain Rust, so they build and are tested on every OS; `shell`, `monitors`,
//! `hotkeys`, `paste`, `clipboard`, `apps`, `imaging`, `awake`, `sampler`, `processes`,
//! `autostart`, `color`, `audio` and `console` (its Win32 half) talk to Win32, `media` to WinRT.

pub mod app_names;
#[cfg(target_os = "windows")]
pub(crate) mod apps;
#[cfg(target_os = "windows")]
pub(crate) mod audio;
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
pub(crate) mod paste;
pub mod process_table;
#[cfg(target_os = "windows")]
pub(crate) mod processes;
pub mod run_key;
#[cfg(target_os = "windows")]
pub(crate) mod sampler;
pub mod screens;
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
#[cfg(target_os = "windows")]
pub(crate) fn open_url(url: &str) -> anyhow::Result<()> {
    use ::windows::Win32::UI::Shell::ShellExecuteW;
    use ::windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use ::windows::core::{HSTRING, PCWSTR, w};
    let target = HSTRING::from(url);
    // SAFETY: every string is NUL-terminated and outlives the call, which keeps no pointer.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &target,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // A value above 32 is success; the rest are error codes.
    let code = result.0 as isize;
    anyhow::ensure!(
        code > 32,
        "could not open {url} (ShellExecute error {code})"
    );
    Ok(())
}
