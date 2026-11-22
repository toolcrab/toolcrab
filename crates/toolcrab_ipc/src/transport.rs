//! The byte stream under the protocol: where the app listens and how a client reaches it.

use std::fmt;
use std::io;
use std::path::PathBuf;

/// Where the app listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// A Unix domain socket file.
    UnixPath(PathBuf),
    /// A Windows named pipe, such as `\\.\pipe\toolcrab`.
    Pipe(String),
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Endpoint::UnixPath(path) => write!(f, "{}", path.display()),
            Endpoint::Pipe(name) => f.write_str(name),
        }
    }
}

impl Endpoint {
    /// The named pipe `\\.\pipe\<name>-<user SID>`: one per user, as a socket in the user's
    /// own folder is. Fails where there are no named pipes.
    pub fn user_pipe(name: &str) -> io::Result<Endpoint> {
        Ok(Endpoint::Pipe(format!(r"\\.\pipe\{name}-{}", user_id()?)))
    }
}

#[cfg(not(windows))]
fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "named pipes are not available on this system",
    )
}

#[cfg(unix)]
pub(crate) use unix::*;

#[cfg(windows)]
mod pipe;
#[cfg(windows)]
pub(crate) use pipe::*;

#[cfg(not(any(unix, windows)))]
pub(crate) use none::*;

#[cfg(unix)]
mod unix {
    use std::fs;
    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    use anyhow::{Context, Result};

    use super::{Endpoint, unsupported};
    use crate::server::AlreadyRunning;

    pub(crate) use std::os::unix::net::UnixStream as Stream;

    pub(crate) struct Listener(UnixListener, Endpoint);

    impl Listener {
        pub(crate) fn accept(&self) -> io::Result<Stream> {
            self.0.accept().map(|(stream, _)| stream)
        }

        pub(crate) fn waker(&self) -> Waker {
            Waker(self.1.clone())
        }
    }

    /// Wakes a blocked `accept` with one connection of our own.
    pub(crate) struct Waker(Endpoint);

    impl Waker {
        pub(crate) fn wake(&self) {
            let _ = connect(&self.0);
        }
    }

    pub(crate) fn connect(endpoint: &Endpoint) -> io::Result<Stream> {
        match endpoint {
            Endpoint::UnixPath(path) => Stream::connect(path),
            Endpoint::Pipe(_) => Err(unsupported()),
        }
    }

    /// Listens on a socket file (mode 0600), creating its directory. A file left by a crashed
    /// run is replaced; if a live instance answers on it, the error is an `AlreadyRunning`.
    pub(crate) fn listen(endpoint: &Endpoint) -> Result<Listener> {
        let path = match endpoint {
            Endpoint::UnixPath(path) => path,
            Endpoint::Pipe(_) => return Err(unsupported().into()),
        };
        if path.exists() {
            if Stream::connect(path).is_ok() {
                return Err(AlreadyRunning.into());
            }
            fs::remove_file(path)
                .with_context(|| format!("cannot remove stale socket {}", path.display()))?;
        }
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        }
        let listener = UnixListener::bind(path)
            .with_context(|| format!("cannot listen on {}", path.display()))?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .with_context(|| format!("cannot restrict {}", path.display()))?;
        Ok(Listener(listener, endpoint.clone()))
    }

    /// Removes what `listen` left behind, once the listener is gone.
    pub(crate) fn remove(endpoint: &Endpoint) {
        if let Endpoint::UnixPath(path) = endpoint {
            let _ = fs::remove_file(path);
        }
    }

    pub(super) fn user_id() -> io::Result<String> {
        Err(unsupported())
    }
}

/// Stand-ins where no transport exists yet: every call fails, so no value is ever made.
#[cfg(not(any(unix, windows)))]
mod none {
    use std::io;
    use std::time::Duration;

    use anyhow::Result;

    use super::{Endpoint, unsupported};

    pub(crate) enum Stream {}

    impl Stream {
        pub(crate) fn try_clone(&self) -> io::Result<Stream> {
            match *self {}
        }

        pub(crate) fn set_read_timeout(&self, _: Option<Duration>) -> io::Result<()> {
            match *self {}
        }

        pub(crate) fn set_write_timeout(&self, _: Option<Duration>) -> io::Result<()> {
            match *self {}
        }
    }

    impl io::Read for Stream {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            match *self {}
        }
    }

    impl io::Write for Stream {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            match *self {}
        }

        fn flush(&mut self) -> io::Result<()> {
            match *self {}
        }
    }

    pub(crate) enum Listener {}

    impl Listener {
        pub(crate) fn accept(&self) -> io::Result<Stream> {
            match *self {}
        }

        pub(crate) fn waker(&self) -> Waker {
            match *self {}
        }
    }

    pub(crate) enum Waker {}

    impl Waker {
        pub(crate) fn wake(&self) {
            match *self {}
        }
    }

    pub(crate) fn connect(_: &Endpoint) -> io::Result<Stream> {
        Err(unsupported())
    }

    pub(crate) fn listen(_: &Endpoint) -> Result<Listener> {
        Err(unsupported().into())
    }

    pub(crate) fn remove(_: &Endpoint) {}

    pub(super) fn user_id() -> io::Result<String> {
        Err(unsupported())
    }
}
