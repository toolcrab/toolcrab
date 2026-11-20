//! Linux backend. Only session detection and the os-release reader exist so far; they are plain
//! Rust, so they build and are tested on every OS. The other modules are placeholders for the
//! X11, Wayland and portal code.

pub mod os_release;
#[cfg(target_os = "linux")]
mod portal;
pub mod session;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(target_os = "linux")]
mod x11;
