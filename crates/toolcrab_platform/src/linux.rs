//! Linux backend. Session detection and the os-release reader are plain Rust, so they build and
//! are tested on every OS. The tray is a StatusNotifierItem; the X11, Wayland and portal modules
//! are placeholders.

pub mod os_release;
#[cfg(target_os = "linux")]
mod portal;
pub mod session;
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
