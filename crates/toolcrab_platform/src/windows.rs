//! Windows backend. The tray icon is a notification-area icon (`Shell_NotifyIconW`) owned by a
//! hidden window on its own thread; the displays come from the monitors' work areas. The
//! screen arithmetic, the tray glyph and the tray menu's model are plain Rust, so they build
//! and are tested on every OS; `shell` and `monitors` talk to Win32.

pub mod glyph;
pub mod menu;
#[cfg(target_os = "windows")]
pub(crate) mod monitors;
pub mod screens;
#[cfg(target_os = "windows")]
pub(crate) mod shell;

/// How long the popover may be without focus before it counts as lost: pressing the tray icon
/// activates the taskbar, and the click that follows on release must find the popover still
/// open to close it rather than open it again.
pub const FOCUS_LOSS_GRACE: std::time::Duration = std::time::Duration::from_millis(300);
