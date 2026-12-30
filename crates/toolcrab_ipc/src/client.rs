//! Sends one request to the running app and reads its response.

use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::time::Duration;

use anyhow::{Context, Result};

use crate::protocol::{Request, Response};
use crate::transport::{self, Endpoint};

/// How long the client waits for an answer. Longer than the app's own main-thread timeout,
/// so the app's error message arrives first.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);

/// The endpoint does not exist or nobody listens on it.
#[derive(Debug)]
pub struct NotRunning;

impl std::fmt::Display for NotRunning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("toolcrab is not running (start it by running `toolcrab` without arguments)")
    }
}

impl std::error::Error for NotRunning {}

/// Sends `request` to the server at `endpoint` and returns its response. When no app listens
/// there, the error is a [`NotRunning`] (check with `error.is::<NotRunning>()`).
pub fn send(endpoint: &Endpoint, request: &Request) -> Result<Response> {
    send_within(endpoint, request, RESPONSE_TIMEOUT)
}

/// [`send`] that gives up when writing the request or waiting for the answer takes longer than
/// `timeout`.
pub fn send_within(endpoint: &Endpoint, request: &Request, timeout: Duration) -> Result<Response> {
    let mut stream = match transport::connect(endpoint) {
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
            return Err(error).with_context(|| format!("cannot connect to {endpoint}"));
        }
    };
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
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
