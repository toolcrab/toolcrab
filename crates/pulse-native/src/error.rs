//! The error type shared by every operation of the crate.

use std::fmt;
use std::io;
use std::path::PathBuf;

/// Result alias used throughout the crate.
pub type Result<T> = std::result::Result<T, Error>;

/// An error code sent by the server in an error reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ServerError(pub u32);

impl ServerError {
    /// The object addressed does not exist (an unknown index or name).
    pub const NO_ENTITY: ServerError = ServerError(5);

    /// The protocol's name for this code, or `None` for a code this crate does not know.
    pub fn name(self) -> Option<&'static str> {
        const NAMES: [&str; 27] = [
            "ok",
            "access denied",
            "unknown command",
            "invalid argument",
            "entity exists",
            "no such entity",
            "connection refused",
            "protocol error",
            "timeout",
            "no authentication key",
            "internal error",
            "connection terminated",
            "entity killed",
            "invalid server",
            "module initialization failed",
            "bad state",
            "no data",
            "incompatible protocol version",
            "too large",
            "not supported",
            "unknown error code",
            "no such extension",
            "obsolete functionality",
            "missing implementation",
            "client forked",
            "input/output error",
            "device or resource busy",
        ];
        NAMES.get(self.0 as usize).copied()
    }
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.name() {
            Some(name) => write!(f, "{name} (code {})", self.0),
            None => write!(f, "server error code {}", self.0),
        }
    }
}

/// Everything that can go wrong while talking to the server.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The transport failed.
    Io(io::Error),
    /// The server sent bytes that do not follow the protocol.
    Protocol(String),
    /// The server answered a request with an error code.
    Server(ServerError),
    /// The server rejected the authentication step.
    Auth(ServerError),
    /// The server speaks a protocol version older than [`crate::MIN_PROTOCOL_VERSION`].
    Version {
        /// The version the server offered.
        server: u16,
        /// The lowest version this crate supports.
        minimum: u16,
    },
    /// The server killed the record stream (its source went away, for example).
    StreamKilled,
    /// An argument was rejected before anything was sent (a name with a NUL byte, a
    /// volume without channels, ...).
    InvalidArgument(String),
    /// No server socket could be reached; holds every path that was tried, in order.
    NoServer(Vec<PathBuf>),
    /// `$PULSE_SERVER` names no address this crate can use (only local Unix sockets are
    /// supported, not TCP or host names); holds the variable's value.
    UnsupportedServer(String),
    /// Writing a packet failed, so part of it may be on the wire and the connection is out of
    /// step with the server. Returned by the failed write, with the kind of its I/O error
    /// (`WouldBlock` or `TimedOut` for a write timeout), and by every later call on the
    /// connection, which then leaves the stream untouched. Open a new connection.
    Broken(io::ErrorKind),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "i/o error: {e}"),
            Error::Protocol(msg) => write!(f, "protocol error: {msg}"),
            Error::Server(code) => write!(f, "server error: {code}"),
            Error::Auth(code) => write!(f, "authentication failed: {code}"),
            Error::Version { server, minimum } => write!(
                f,
                "server protocol version {server} is older than the supported minimum {minimum}"
            ),
            Error::StreamKilled => write!(f, "the server killed the stream"),
            Error::InvalidArgument(msg) => write!(f, "invalid argument: {msg}"),
            Error::NoServer(tried) if tried.is_empty() => {
                write!(f, "no sound server socket candidate found")
            }
            Error::NoServer(tried) => {
                write!(f, "no sound server reachable; tried")?;
                for path in tried {
                    write!(f, " {}", path.display())?;
                }
                Ok(())
            }
            Error::UnsupportedServer(value) => write!(
                f,
                "no usable address in PULSE_SERVER={value:?}: only local Unix sockets \
                 (unix:/path or /path) are supported"
            ),
            Error::Broken(kind) => write!(
                f,
                "the connection is unusable after a failed packet write ({kind})"
            ),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

pub(crate) fn protocol(msg: impl Into<String>) -> Error {
    Error::Protocol(msg.into())
}

pub(crate) fn invalid(msg: impl Into<String>) -> Error {
    Error::InvalidArgument(msg.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_codes_have_names_and_unknown_codes_do_not() {
        assert_eq!(ServerError(0).name(), Some("ok"));
        assert_eq!(ServerError(1).name(), Some("access denied"));
        assert_eq!(ServerError(5).name(), Some("no such entity"));
        assert_eq!(ServerError(26).name(), Some("device or resource busy"));
        assert_eq!(ServerError(27).name(), None);
        assert_eq!(ServerError(u32::MAX).name(), None);
        assert_eq!(ServerError(5).to_string(), "no such entity (code 5)");
        assert_eq!(ServerError(99).to_string(), "server error code 99");
    }

    #[test]
    fn display_lists_tried_paths() {
        let e = Error::NoServer(vec!["/a/native".into(), "/b/native".into()]);
        assert_eq!(
            e.to_string(),
            "no sound server reachable; tried /a/native /b/native"
        );
        assert!(
            Error::NoServer(vec![])
                .to_string()
                .contains("no sound server")
        );
    }

    #[test]
    fn display_names_the_unsupported_value_and_the_broken_cause() {
        let e = Error::UnsupportedServer("tcp:box:4713".into());
        assert!(e.to_string().contains("\"tcp:box:4713\""), "{e}");
        let e = Error::Broken(io::ErrorKind::TimedOut);
        assert!(e.to_string().contains("timed out"), "{e}");
    }
}
