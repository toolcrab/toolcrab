//! Pasting into the foreground app: a synthetic Ctrl+V (and an Enter) through `SendInput`, which
//! needs no permission (Windows only drops it for a window of a higher integrity level).

use ::windows::Win32::Foundation::{E_ACCESSDENIED, HANDLE};
use ::windows::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use ::windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use ::windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MapVirtualKeyW, SendInput,
    VIRTUAL_KEY,
};
use ::windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
use ::windows::core::Owned;

use super::keys::{self, KeyStroke, Token};
use crate::PasteIntoElevated;

pub(crate) fn this_app_is_active() -> bool {
    keys::focus_is_ours(foreground_pid(), std::process::id())
}

/// The process of the foreground window; `None` without one.
fn foreground_pid() -> Option<u32> {
    // SAFETY: takes nothing; the handle may be null.
    let window = unsafe { GetForegroundWindow() };
    let mut pid = 0u32;
    // SAFETY: `pid` is a live u32 the call writes once; a null or gone window returns 0.
    let thread = unsafe { GetWindowThreadProcessId(window, Some(&raw mut pid)) };
    (thread != 0).then_some(pid)
}

pub(crate) fn paste_into_frontmost() -> anyhow::Result<()> {
    refuse_elevated_target()?;
    send_strokes(&keys::paste_strokes(is_down), "Ctrl+V")
}

pub(crate) fn press_enter() -> anyhow::Result<()> {
    refuse_elevated_target()?;
    send_strokes(&keys::enter_strokes(is_down), "Enter")
}

/// [`PasteIntoElevated`] when Windows would drop our keys for the foreground app.
fn refuse_elevated_target() -> anyhow::Result<()> {
    anyhow::ensure!(
        !foreground_pid().is_some_and(out_of_reach),
        PasteIntoElevated
    );
    Ok(())
}

/// Whether Windows keeps Toolcrab from reaching process `pid` (keys, UI Automation): it runs
/// with higher rights than ours.
pub(super) fn out_of_reach(pid: u32) -> bool {
    // SAFETY: plain values.
    let target = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
        .ok()
        .and_then(|process| {
            // SAFETY: the handle is this call's and is closed once.
            let process = unsafe { Owned::new(process) };
            token(*process)
        });
    // SAFETY: a pseudo handle that needs no closing.
    let ours = token(unsafe { GetCurrentProcess() });
    keys::keys_dropped(ours, target)
}

/// The elevation `process`'s token tells, [`Token::Closed`] when Windows denies access to it;
/// `None` when it cannot be read for another reason.
fn token(process: HANDLE) -> Option<Token> {
    let mut token = HANDLE::default();
    // SAFETY: the token pointer is to a live local.
    if let Err(error) = unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut token) } {
        return (error.code() == E_ACCESSDENIED).then_some(Token::Closed);
    }
    // SAFETY: the token is this call's and is closed once.
    let token = unsafe { Owned::new(token) };
    let mut elevation = TOKEN_ELEVATION::default();
    let mut len = 0u32;
    // SAFETY: `elevation` is a live struct of the size passed; `len` a live local.
    unsafe {
        GetTokenInformation(
            *token,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &raw mut len,
        )
    }
    .ok()?;
    Some(Token::Elevated(elevation.TokenIsElevated != 0))
}

/// Sends `strokes` as one `SendInput`, marked as Toolcrab's own
/// ([`super::watch_model::OWN_INPUT`]); `what` names them in the error.
pub(crate) fn send_strokes(strokes: &[KeyStroke], what: &str) -> anyhow::Result<()> {
    let inputs: Vec<INPUT> = strokes.iter().copied().map(input).collect();
    // SAFETY: `inputs` is a live slice of keyboard INPUTs, each of the size passed.
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    anyhow::ensure!(
        sent as usize == inputs.len(),
        "Windows took {sent} of the {} key events of {what}",
        inputs.len()
    );
    Ok(())
}

pub(super) fn is_down(key: u16) -> bool {
    // SAFETY: reads one key's state; any virtual-key code is valid.
    let state = unsafe { GetAsyncKeyState(i32::from(key)) };
    state < 0
}

/// The key's scan code on the current layout (0 for a key without one), which some apps, such
/// as the Remote Desktop client, read instead of the virtual key.
fn scan_code(key: u16) -> u16 {
    // SAFETY: a plain lookup; any code is valid and an unknown one maps to 0.
    let scan = unsafe { MapVirtualKeyW(u32::from(key), MAPVK_VK_TO_VSC) };
    u16::try_from(scan).unwrap_or(0)
}

fn input(stroke: KeyStroke) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if stroke.up {
        flags |= KEYEVENTF_KEYUP;
    }
    if stroke.extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(stroke.key),
                wScan: scan_code(stroke.key),
                dwFlags: flags,
                dwExtraInfo: super::watch_model::OWN_INPUT,
                ..Default::default()
            },
        },
    }
}
