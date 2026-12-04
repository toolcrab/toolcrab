//! Pasting into the foreground app: a synthetic Ctrl+V (and an Enter) through `SendInput`, which
//! needs no permission (Windows only drops it for a window of a higher integrity level).

use ::windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MapVirtualKeyW, SendInput,
    VIRTUAL_KEY,
};
use ::windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use super::keys::{self, KeyStroke};

pub(crate) fn this_app_is_active() -> bool {
    // SAFETY: takes nothing; the handle may be null.
    let window = unsafe { GetForegroundWindow() };
    let mut pid = 0u32;
    // SAFETY: `pid` is a live u32 the call writes once; a null or gone window returns 0.
    let thread = unsafe { GetWindowThreadProcessId(window, Some(&raw mut pid)) };
    let pid = (thread != 0).then_some(pid);
    keys::focus_is_ours(pid, std::process::id())
}

pub(crate) fn paste_into_frontmost() -> anyhow::Result<()> {
    send_strokes(&keys::paste_strokes(is_down), "Ctrl+V")
}

pub(crate) fn press_enter() -> anyhow::Result<()> {
    send_strokes(&keys::enter_strokes(is_down), "Enter")
}

/// Sends `strokes` as one `SendInput`; `what` names them in the error.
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

/// Whether `key` is down now (the state's top bit).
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
                ..Default::default()
            },
        },
    }
}
