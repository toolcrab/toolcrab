//! Linux backend. Session detection, the os-release reader, the X11 screen arithmetic, the
//! startup-notification message and the portal's shortcut rules are plain Rust, so they build
//! and are tested on every OS. The tray is a StatusNotifierItem; X11 gives the displays and the
//! popover's panel window; the portal gives the hotkeys; the Wayland module is a placeholder.

use crate::PanelWindow;
use session::Protocol;

pub mod os_release;
#[cfg(target_os = "linux")]
pub(crate) mod portal;
pub mod screens;
pub mod session;
pub mod shortcuts;
pub mod startup;
#[cfg(target_os = "linux")]
pub(crate) mod tray;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(target_os = "linux")]
mod x11;

/// Steers GPUI to [`session::backend`]: on GNOME it hides `WAYLAND_DISPLAY` so GPUI connects to
/// XWayland. Runs while the process has a single thread.
#[cfg(target_os = "linux")]
pub(crate) fn choose_display_backend() {
    let Some(session) = session::current() else {
        return;
    };
    if session.protocol == session::Protocol::Wayland
        && session::backend(&session) == session::Protocol::X11
    {
        // SAFETY: `main` calls this before GPUI or any other thread starts.
        unsafe { std::env::remove_var("WAYLAND_DISPLAY") };
    }
}

/// How the popover's window is made where the app's windows use `backend`: X11 window managers
/// give an override-redirect pop-up no keyboard focus, so there it is a managed window that
/// `finish_panel` makes a panel.
pub fn panel_window_for(backend: Protocol) -> PanelWindow {
    match backend {
        Protocol::X11 => PanelWindow::Managed,
        Protocol::Wayland | Protocol::Unknown => PanelWindow::PopUp,
    }
}

/// How long a `panel` window may be without keyboard focus before it counts as lost: a managed
/// X11 window gets a focus-out for a passing grab of the window manager, which GPUI does not
/// tell from a real one.
pub fn focus_loss_grace_for(panel: PanelWindow) -> std::time::Duration {
    match panel {
        PanelWindow::Managed => std::time::Duration::from_millis(150),
        PanelWindow::PopUp => std::time::Duration::ZERO,
    }
}

/// The protocol GPUI's windows use in this process.
#[cfg(target_os = "linux")]
fn window_protocol() -> Protocol {
    session::current().map_or(Protocol::Unknown, |session| session::backend(&session))
}

#[cfg(target_os = "linux")]
pub(crate) fn panel_window() -> PanelWindow {
    panel_window_for(window_protocol())
}

#[cfg(target_os = "linux")]
pub(crate) fn finish_panel(
    window: &dyn raw_window_handle::HasWindowHandle,
    frame: crate::ScreenRect,
) -> anyhow::Result<()> {
    match panel_window() {
        PanelWindow::Managed => x11::finish_panel(window, frame),
        PanelWindow::PopUp => Ok(()),
    }
}

/// Ends the launch sequence `id` that the desktop started for a tray click (its busy cursor
/// runs until the sequence ends). Only X11 windows end one this way; a Wayland window would
/// have to be activated with it.
#[cfg(target_os = "linux")]
pub(crate) fn end_startup(id: &str) -> anyhow::Result<()> {
    match window_protocol() {
        Protocol::X11 => x11::end_startup(id),
        Protocol::Wayland | Protocol::Unknown => Ok(()),
    }
}

#[cfg(target_os = "linux")]
pub(crate) use portal::register_hotkeys;

/// The tray's and the hotkeys' support, asked on one session bus connection that must answer
/// within `tray::PROBE_TIMEOUT` in all; no answer in time offers neither.
#[cfg(target_os = "linux")]
pub(crate) fn bus_support() -> (crate::Support, crate::Support) {
    let probe = || -> zbus::Result<_> {
        let connection = zbus::blocking::Connection::session()?;
        Ok((
            tray::support_on(&connection),
            portal::support_on(&connection),
        ))
    };
    match tray::within(tray::PROBE_TIMEOUT, probe) {
        Some(Ok(found)) => found,
        Some(Err(_)) | None => (crate::Support::Absent, crate::Support::Absent),
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn displays() -> Vec<crate::Display> {
    match window_protocol() {
        Protocol::X11 => x11::displays(),
        Protocol::Wayland | Protocol::Unknown => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_x11_windows_are_made_panels_after_creation() {
        assert_eq!(panel_window_for(Protocol::X11), PanelWindow::Managed);
        assert_eq!(panel_window_for(Protocol::Wayland), PanelWindow::PopUp);
        assert_eq!(panel_window_for(Protocol::Unknown), PanelWindow::PopUp);
    }

    #[test]
    fn only_a_managed_panel_waits_before_focus_counts_as_lost() {
        let managed = focus_loss_grace_for(PanelWindow::Managed);
        assert!(managed > std::time::Duration::ZERO);
        assert!(
            managed < std::time::Duration::from_millis(300),
            "short enough to feel immediate: {managed:?}"
        );
        assert_eq!(
            focus_loss_grace_for(PanelWindow::PopUp),
            std::time::Duration::ZERO
        );
    }

    #[test]
    fn gnome_on_wayland_gets_the_x11_panel() {
        let gnome = session::detect(|name| match name {
            "WAYLAND_DISPLAY" => Some("wayland-0".into()),
            "DISPLAY" => Some(":0".into()),
            "XDG_CURRENT_DESKTOP" => Some("ubuntu:GNOME".into()),
            _ => None,
        });
        assert_eq!(
            panel_window_for(session::backend(&gnome)),
            PanelWindow::Managed
        );
    }
}
