//! Linux backend. Only session detection exists so far; it is plain Rust, so it builds and is
//! tested on every OS. The other modules are placeholders for the X11, Wayland and portal code.

#[cfg(target_os = "linux")]
mod portal;
pub mod session;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(target_os = "linux")]
mod x11;
