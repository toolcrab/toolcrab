//! Windows backend. The tray icon is a notification-area icon (`Shell_NotifyIconW`) owned by a
//! hidden window on its own thread; the displays come from the monitors' work areas; the
//! hotkeys live on their own thread, a paste is a synthetic Ctrl+V, keep awake is a power
//! request and the island is GPUI's pop-up window made a layered, never-activated overlay. The
//! screen arithmetic, the tray glyph, the tray menu's model, the keys' numbers, the clipboard's
//! formats, the naming of apps, the app list's rules, the machine load's arithmetic, the
//! process table's rules, the colour loupe's rules, the settings pages, the media sessions'
//! names, the sound model, the per-app volume's rules, the overlay's rules, the selection
//! reader's rules and the key and app watches' rules are plain Rust, so they build and are
//! tested on every OS; `shell`, `monitors`, `hotkeys`, `paste`, `caret`, `clipboard`, `apps`,
//! `app_list`, `imaging`, `awake`, `sampler`, `processes`, `autostart`, `color`, `audio`,
//! `audio_boost`, `overlay`, `selection` (with UI Automation), `watches` and `console` (its
//! Win32 half) talk to Win32, `media` to WinRT.

#[cfg(target_os = "windows")]
pub(crate) mod app_list;
pub mod app_list_model;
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
pub(crate) mod caret;
#[cfg(target_os = "windows")]
pub(crate) mod clipboard;
#[cfg(target_os = "windows")]
pub(crate) mod color;
pub mod console;
#[cfg(target_os = "windows")]
pub(crate) mod files;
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
#[cfg(target_os = "windows")]
pub(crate) mod selection;
pub mod selection_model;
pub mod session_model;
pub mod settings;
#[cfg(target_os = "windows")]
pub(crate) mod shell;
#[cfg(target_os = "windows")]
pub(crate) mod user_folders;
pub mod watch_model;
#[cfg(target_os = "windows")]
pub(crate) mod watches;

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

/// Each system sound name the app passes (a macOS name), with the Windows sound event that
/// sounds most like it; the user's sound scheme decides what it plays.
pub const SOUND_EVENTS: [(&str, &str); 2] = [("Glass", "SystemNotification"), ("Tink", ".Default")];

/// The Windows sound event for the system sound `name`.
pub fn sound_event(name: &str) -> Option<&'static str> {
    SOUND_EVENTS
        .iter()
        .find(|(sound, _)| *sound == name)
        .map(|(_, event)| *event)
}

/// Starts the sound event for `name` without waiting for it; false for an unknown name or an
/// event the scheme leaves silent.
#[cfg(target_os = "windows")]
pub(crate) fn play_system_sound(name: &str) -> bool {
    use ::windows::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_ASYNC, SND_NODEFAULT};
    let Some(event) = sound_event(name) else {
        return false;
    };
    let wide: Vec<u16> = event.encode_utf16().chain([0]).collect();
    // SAFETY: `wide` is a NUL-terminated string that outlives the call; with `SND_ALIAS` the
    // sound is looked up by that name, and `SND_ASYNC` copies what it needs before returning.
    unsafe {
        PlaySoundW(
            ::windows::core::PCWSTR(wide.as_ptr()),
            None,
            SND_ALIAS | SND_ASYNC | SND_NODEFAULT,
        )
    }
    .as_bool()
}

/// Whether "Animation effects" (Settings → Accessibility → Visual effects) is off; a failed
/// read counts as on.
#[cfg(target_os = "windows")]
pub(crate) fn reduce_motion() -> bool {
    use ::windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };
    use ::windows::core::BOOL;
    let mut animate = BOOL(1);
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL to `animate`, which outlives the call.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut animate).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    read.is_ok() && !animate.as_bool()
}

/// System sounds: always there, but never in a test build, so no test makes a sound.
#[cfg(target_os = "windows")]
pub(crate) fn sound_support() -> crate::Support {
    if cfg!(any(test, feature = "test-support")) {
        crate::Support::Absent
    } else {
        crate::Support::Available
    }
}

/// Seconds east of UTC of a local time read at about the same moment as a UTC time, both as
/// `[year, month, day, hour, minute, second]`; rounded to a quarter hour, as every time zone is,
/// so a second that ticked between the two reads does not show.
pub fn offset_between(local: [i64; 6], utc: [i64; 6]) -> i32 {
    let days = match local[..3].cmp(&utc[..3]) {
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
        std::cmp::Ordering::Less => -1,
    };
    let seconds = |t: [i64; 6]| t[3] * 3600 + t[4] * 60 + t[5];
    let raw = days * 86_400 + seconds(local) - seconds(utc);
    let quarter = 900;
    i32::try_from((raw + raw.signum() * quarter / 2) / quarter * quarter).unwrap_or(0)
}

/// Seconds east of UTC of local time now.
#[cfg(target_os = "windows")]
pub(crate) fn utc_offset_now() -> i32 {
    use ::windows::Win32::Foundation::SYSTEMTIME;
    use ::windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
    let fields =
        |t: SYSTEMTIME| [t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond].map(i64::from);
    // SAFETY: both only return the system's clock.
    let (local, utc) = unsafe { (GetLocalTime(), GetSystemTime()) };
    offset_between(fields(local), fields(utc))
}

/// Opens `url` (a web page or a `ms-settings:` page) with the program the user set for it.
/// Waits up to about 2 s for the shell's answer; past that the shell is still opening it and
/// this returns `Ok`.
#[cfg(target_os = "windows")]
pub(crate) fn open_url(url: &str) -> anyhow::Result<()> {
    let target = url.to_owned();
    on_shell_thread(url, move || shell_open(&target))
}

/// Runs `call` (a shell call named `what` in errors) on a thread of its own with COM, and waits
/// up to about 2 s for its result; past that the shell is still at it and this returns `Ok`.
#[cfg(target_os = "windows")]
fn on_shell_thread(
    what: &str,
    call: impl FnOnce() -> anyhow::Result<()> + Send + 'static,
) -> anyhow::Result<()> {
    on_shell_thread_within(what, std::time::Duration::from_secs(2), call).map(|_| ())
}

/// Runs `call` like [`on_shell_thread`] and gives its value; `None` when it is still at it
/// after `wait`.
#[cfg(target_os = "windows")]
fn on_shell_thread_within<T: Send + 'static>(
    what: &str,
    wait: std::time::Duration,
    call: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<Option<T>> {
    use ::windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use std::sync::mpsc;
    let (sender, receiver) = mpsc::channel();
    // Shell calls pump window messages, which on the UI thread re-enter GPUI's window procedure
    // while it is borrowed (a panic there aborts the app), so they run on their own thread.
    std::thread::Builder::new()
        .name("toolcrab-open".into())
        .spawn(move || {
            // SAFETY: no reserved pointer; a success is balanced by `CoUninitialize` below.
            let com =
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
            let _ = sender.send(call());
            if com.is_ok() {
                // SAFETY: balances the successful `CoInitializeEx` above on this thread.
                unsafe { CoUninitialize() };
            }
        })
        .map_err(|error| anyhow::anyhow!("could not start opening {what}: {error}"))?;
    match receiver.recv_timeout(wait) {
        Ok(result) => result.map(Some),
        Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            anyhow::bail!("the shell gave no answer about {what}")
        }
    }
}

/// The shell's "open" of `target` (a URL, a file or a folder) on this thread, which has COM.
#[cfg(target_os = "windows")]
fn shell_open(target: impl Into<::windows::core::HSTRING>) -> anyhow::Result<()> {
    use ::windows::Win32::UI::Shell::{
        SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use ::windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use ::windows::core::{PCWSTR, w};
    let target = target.into();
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
    unsafe { ShellExecuteExW(&mut info) }
        .map_err(|error| anyhow::anyhow!("could not open {target}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::{SOUND_EVENTS, offset_between, sound_event};

    #[test]
    fn each_sound_with_a_windows_event_is_a_known_system_sound() {
        for (name, event) in SOUND_EVENTS {
            assert!(crate::linux::sound::event_id(name).is_some(), "{name}");
            assert_eq!(sound_event(name), Some(event));
        }
        assert_eq!(sound_event("Nope"), None);
        assert_eq!(sound_event("glass"), None, "names are exact");
    }

    #[test]
    fn the_offset_counts_the_day_boundary_and_hides_a_tick_between_the_reads() {
        let at = |d: i64, h: i64, m: i64, s: i64| [2026, 11, d, h, m, s];
        assert_eq!(offset_between(at(26, 9, 0, 0), at(26, 9, 0, 0)), 0);
        assert_eq!(offset_between(at(26, 11, 0, 0), at(26, 9, 0, 0)), 7200);
        assert_eq!(
            offset_between(at(26, 1, 0, 0), at(25, 23, 0, 0)),
            7200,
            "past midnight"
        );
        assert_eq!(
            offset_between(at(25, 19, 0, 0), at(26, 0, 0, 0)),
            -18_000,
            "New York"
        );
        assert_eq!(
            offset_between(at(26, 14, 45, 0), at(26, 9, 0, 0)),
            20_700,
            "Nepal"
        );
        assert_eq!(
            offset_between(at(26, 11, 0, 1), at(26, 9, 0, 0)),
            7200,
            "a tick"
        );
        assert_eq!(offset_between(at(26, 3, 59, 59), at(26, 9, 0, 0)), -18_000);
        assert_eq!(
            offset_between([2027, 1, 1, 0, 30, 0], [2026, 12, 31, 22, 30, 0]),
            7200,
            "across a new year"
        );
    }
}
