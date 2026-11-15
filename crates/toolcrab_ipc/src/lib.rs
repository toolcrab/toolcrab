//! Local IPC between the running app and its CLI (and later the MCP wrapper): JSON lines
//! over a Unix socket. See `protocol` for the format.

mod client;
pub mod lines;
pub mod protocol;
mod server;

pub use client::{NotRunning, send};
pub use protocol::{ErrorBody, Request, Response, VERSION};
pub use server::{AlreadyRunning, Handler, Server};

/// A test directory that is removed when the returned guard is dropped.
#[cfg(test)]
pub(crate) fn test_dir(name: &str) -> toolcrab_core::testing::TempDir {
    toolcrab_core::testing::TempDir::new(name)
}
