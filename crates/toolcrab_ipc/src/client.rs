//! Sends one request to the running app and reads its response.

use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};

use crate::protocol::{Request, Response};

/// How long the client waits for an answer. Longer than the app's own main-thread timeout,
/// so the app's error message arrives first.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);

/// The socket does not exist or nobody listens on it.
#[derive(Debug)]
pub struct NotRunning;

impl std::fmt::Display for NotRunning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("toolcrab is not running (start it by running `toolcrab` without arguments)")
    }
}

impl std::error::Error for NotRunning {}

/// Sends `request` to the server at `socket` and returns its response. When no app listens
/// there, the error is a `NotRunning` (check with `error.is::<NotRunning>()`).
pub fn send(socket: &Path, request: &Request) -> Result<Response> {
    let mut stream = match UnixStream::connect(socket) {
        Ok(stream) => stream,
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::ConnectionRefused
            ) =>
        {
            return Err(NotRunning.into());
        }
        Err(error) => {
            return Err(error).with_context(|| format!("cannot connect to {}", socket.display()));
        }
    };
    stream.set_read_timeout(Some(RESPONSE_TIMEOUT))?;
    let mut line = serde_json::to_vec(request)?;
    line.push(b'\n');
    stream.write_all(&line).context("cannot send the request")?;

    let mut reply = Vec::new();
    BufReader::new(stream)
        .read_until(b'\n', &mut reply)
        .context("no answer from toolcrab")?;
    if reply.is_empty() {
        anyhow::bail!("toolcrab closed the connection without an answer");
    }
    serde_json::from_slice(&reply).context("invalid answer from toolcrab")
}
