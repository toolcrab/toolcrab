//! Local IPC between the running app and its CLI and MCP wrapper: JSON lines
//! over a local byte stream (a Unix socket; a named pipe on Windows). See [`protocol`] for
//! the format.

mod client;
pub mod lines;
pub mod protocol;
mod server;
mod transport;

pub use client::{NotRunning, send, send_within};
pub use protocol::{ErrorBody, Request, Response, VERSION};
pub use server::{AlreadyRunning, Handler, Server};
pub use transport::Endpoint;

/// A test directory that is removed when the returned guard is dropped.
#[cfg(test)]
pub(crate) fn test_dir(name: &str) -> toolcrab_core::testing::TempDir {
    toolcrab_core::testing::TempDir::new(name)
}
