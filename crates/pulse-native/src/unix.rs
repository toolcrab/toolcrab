//! Finding and connecting to the local server over its Unix socket.
//!
//! Only local Unix sockets are supported, never TCP. Socket candidates, in order:
//!
//! - when `$PULSE_SERVER` is set and not empty, only its entries (a space-separated list of
//!   `unix:/path` or `/path`, each optionally prefixed with `{machine-id}`, kept only when it
//!   equals the content of `/etc/machine-id`). TCP and host entries are skipped; when no entry
//!   is usable, discovery fails with [`Error::UnsupportedServer`];
//! - otherwise the usable entries of `default-server` in the client config, then
//!   `$PULSE_RUNTIME_PATH/native`, `$XDG_RUNTIME_DIR/pulse/native` and the system-wide
//!   `/var/run/pulse/native`.
//!
//! The client config is the first existing of `$PULSE_CLIENTCONFIG`,
//! `$XDG_CONFIG_HOME/pulse/client.conf` (or `$HOME/.config/pulse/client.conf`) and
//! `/etc/pulse/client.conf`; only `default-server` and `cookie-file` are read from it, and a
//! file over [`MAX_CONFIG_LEN`] bytes is ignored. Cookie candidates: `$PULSE_COOKIE`, the
//! config's `cookie-file`, `$XDG_CONFIG_HOME/pulse/cookie` (or `$HOME/.config/pulse/cookie`),
//! `$HOME/.pulse-cookie`.
//!
//! To stop a reader blocked on another thread, take a [`ShutdownHandle`] first:
//!
//! ```no_run
//! # fn main() -> pulse_native::Result<()> {
//! let mut conn = pulse_native::connect("example")?;
//! let stop = conn.shutdown_handle()?;
//! let reader = std::thread::spawn(move || while conn.next_event().is_ok() {});
//! stop.shutdown()?; // the blocked next_event returns an error, the loop ends
//! reader.join().unwrap();
//! # Ok(())
//! # }
//! ```
//!
//! To wait with a limit instead, use [`Connection::next_event_timeout`] or
//! [`crate::RecordStream::read_timeout`].

use std::ffi::OsString;
use std::io::{self, Read};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use crate::connection::{COOKIE_LEN, Connection, MIN_TIMEOUT, ReadTimeout};
use crate::error::{Error, Result};

/// Largest client config file read; a longer one is ignored.
pub const MAX_CONFIG_LEN: usize = 64 * 1024;

const SYSTEM_SOCKET: &str = "/var/run/pulse/native";
const SYSTEM_CONFIG: &str = "/etc/pulse/client.conf";
const MACHINE_ID: &str = "/etc/machine-id";
const MAX_MACHINE_ID_LEN: usize = 256;

/// Existing socket and cookie candidates, best first.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Discovery {
    /// Socket paths that exist.
    pub sockets: Vec<PathBuf>,
    /// Cookie files that exist.
    pub cookies: Vec<PathBuf>,
}

/// Lists the candidates described in the [module docs](self) and keeps those `exists`
/// confirms. `env` gives the variables (empty and relative paths are ignored); `read` gives at
/// most the number of bytes asked for of a file (the client config and `/etc/machine-id`), as
/// [`read_limited`] does.
///
/// Fails with [`Error::UnsupportedServer`] when `$PULSE_SERVER` holds no usable entry.
pub fn discover(
    env: impl Fn(&str) -> Option<OsString>,
    exists: impl Fn(&Path) -> bool,
    read: impl Fn(&Path, usize) -> io::Result<Vec<u8>>,
) -> Result<Discovery> {
    let var = |name: &str| env(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let home = var("HOME");
    let config_home = var("XDG_CONFIG_HOME").or_else(|| home.as_ref().map(|h| h.join(".config")));
    let config = [
        var("PULSE_CLIENTCONFIG"),
        config_home.as_ref().map(|c| c.join("pulse/client.conf")),
        Some(PathBuf::from(SYSTEM_CONFIG)),
    ]
    .into_iter()
    .flatten()
    .find(|p| exists(p))
    .and_then(|p| read(&p, MAX_CONFIG_LEN + 1).ok())
    .filter(|bytes| bytes.len() <= MAX_CONFIG_LEN)
    .map(|bytes| ClientConfig::parse(&String::from_utf8_lossy(&bytes)))
    .unwrap_or_default();
    let machine_id = || {
        let bytes = read(Path::new(MACHINE_ID), MAX_MACHINE_ID_LEN).ok()?;
        let id = String::from_utf8_lossy(&bytes).trim().to_string();
        (!id.is_empty()).then_some(id)
    };

    let mut sockets = Vec::new();
    let pulse_server = env("PULSE_SERVER")
        .map(|v| v.to_string_lossy().into_owned())
        .filter(|v| !v.trim().is_empty());
    match pulse_server {
        Some(list) => {
            sockets = server_list(&list, machine_id);
            if sockets.is_empty() {
                return Err(Error::UnsupportedServer(list));
            }
        }
        None => {
            if let Some(list) = &config.default_server {
                sockets = server_list(list, machine_id);
            }
            sockets.extend(var("PULSE_RUNTIME_PATH").map(|p| p.join("native")));
            sockets.extend(var("XDG_RUNTIME_DIR").map(|p| p.join("pulse").join("native")));
            sockets.push(PathBuf::from(SYSTEM_SOCKET));
        }
    }

    let mut cookies: Vec<PathBuf> = var("PULSE_COOKIE").into_iter().collect();
    cookies.extend(config.cookie_file);
    cookies.extend(config_home.map(|c| c.join("pulse/cookie")));
    cookies.extend(home.map(|h| h.join(".pulse-cookie")));

    let keep = |paths: Vec<PathBuf>| {
        let mut out: Vec<PathBuf> = Vec::new();
        for p in paths {
            if !out.contains(&p) && exists(&p) {
                out.push(p);
            }
        }
        out
    };
    Ok(Discovery {
        sockets: keep(sockets),
        cookies: keep(cookies),
    })
}

/// The two client config keys this crate uses; the last assignment of each wins.
#[derive(Debug, Default, PartialEq, Eq)]
struct ClientConfig {
    default_server: Option<String>,
    cookie_file: Option<PathBuf>,
}

impl ClientConfig {
    fn parse(text: &str) -> Self {
        let mut config = ClientConfig::default();
        for line in text.lines().map(str::trim) {
            if line.starts_with([';', '#']) {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "default-server" => {
                    config.default_server = (!value.is_empty()).then(|| value.to_string());
                }
                "cookie-file" => {
                    config.cookie_file = Some(PathBuf::from(value)).filter(|p| p.is_absolute());
                }
                _ => {}
            }
        }
        config
    }
}

/// The socket paths of a server list's usable entries, in order.
fn server_list(list: &str, machine_id: impl FnOnce() -> Option<String>) -> Vec<PathBuf> {
    let id = if list.contains('{') {
        machine_id()
    } else {
        None
    };
    list.split_whitespace()
        .filter_map(|entry| socket_of(entry, id.as_deref()))
        .collect()
}

fn socket_of(entry: &str, machine_id: Option<&str>) -> Option<PathBuf> {
    let entry = match entry.strip_prefix('{') {
        Some(rest) => {
            let (id, rest) = rest.split_once('}')?;
            if Some(id) != machine_id {
                return None;
            }
            rest
        }
        None => entry,
    };
    let path = Path::new(entry.strip_prefix("unix:").unwrap_or(entry));
    path.is_absolute().then(|| path.to_path_buf())
}

/// Reads at most `limit` bytes of the file at `path`.
pub fn read_limited(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(limit as u64)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The first cookie `read` returns at least [`COOKIE_LEN`] bytes for, cut to that length.
/// `read` is asked for [`COOKIE_LEN`] bytes, as [`read_limited`] takes it.
pub fn load_cookie(
    candidates: &[PathBuf],
    read: impl Fn(&Path, usize) -> io::Result<Vec<u8>>,
) -> Option<Vec<u8>> {
    candidates.iter().find_map(|p| {
        let mut bytes = read(p, COOKIE_LEN).ok()?;
        (bytes.len() >= COOKIE_LEN).then(|| {
            bytes.truncate(COOKIE_LEN);
            bytes
        })
    })
}

fn discover_from_process() -> Result<(Discovery, Option<Vec<u8>>)> {
    let found = discover(|name| std::env::var_os(name), Path::exists, read_limited)?;
    let cookie = load_cookie(&found.cookies, read_limited);
    Ok((found, cookie))
}

/// Connects to the local server found through the process environment and authenticates
/// as `app_name`.
///
/// When no readable cookie of [`COOKIE_LEN`] bytes is found, [`COOKIE_LEN`] zero bytes are
/// sent. Servers that authenticate the client another way (socket credentials, for example)
/// accept that; others reject the handshake with [`Error::Auth`].
///
/// Nothing here is bounded in time: a frozen server can block it forever, even in the
/// `connect()` call itself. Use [`connect_timeout`] where that matters.
pub fn connect(app_name: &str) -> Result<Connection<UnixStream>> {
    let (found, cookie) = discover_from_process()?;
    connect_any(&found.sockets, cookie.as_deref(), app_name)
}

/// Tries each socket in order; a socket that refuses or is missing moves on to the next one,
/// a server that answers but rejects the handshake ends the search with that error. Not
/// bounded in time, like [`connect`].
pub fn connect_any(
    sockets: &[PathBuf],
    cookie: Option<&[u8]>,
    app_name: &str,
) -> Result<Connection<UnixStream>> {
    connect_any_within(sockets, cookie, app_name, None)
}

/// Like [`connect`], but the `connect()` call and every read and write of the handshake each
/// wait at most `timeout` (raised to [`MIN_TIMEOUT`]). A server that accepts and then stays
/// silent gives [`Error::Io`] of a timeout kind; a socket whose `connect()` does not return in
/// time (a frozen server with a full listen backlog) is skipped like a refused one. The
/// connection returned has no read or write timeout.
///
/// The `connect()` runs on a short-lived helper thread. One that does not return in time is
/// left behind and ends when the kernel gives up on it; each such attempt leaves one thread,
/// so a caller that retries should pause between attempts.
pub fn connect_timeout(app_name: &str, timeout: Duration) -> Result<Connection<UnixStream>> {
    let (found, cookie) = discover_from_process()?;
    connect_any_within(&found.sockets, cookie.as_deref(), app_name, Some(timeout))
}

/// [`connect_any`] with the limits of [`connect_timeout`]; `None` sets no limit.
pub fn connect_any_within(
    sockets: &[PathBuf],
    cookie: Option<&[u8]>,
    app_name: &str,
    timeout: Option<Duration>,
) -> Result<Connection<UnixStream>> {
    let timeout = timeout.map(|t| t.max(MIN_TIMEOUT));
    for path in sockets {
        let stream = match timeout {
            None => UnixStream::connect(path),
            Some(limit) => {
                let path = path.clone();
                within(limit, move || UnixStream::connect(path))
            }
        };
        if let Ok(stream) = stream {
            stream.set_read_timeout(timeout)?;
            stream.set_write_timeout(timeout)?;
            let conn = Connection::handshake(stream, app_name, cookie)?;
            conn.get_ref().set_read_timeout(None)?;
            conn.get_ref().set_write_timeout(None)?;
            return Ok(conn);
        }
    }
    Err(Error::NoServer(sockets.to_vec()))
}

/// Runs `work` on a helper thread and waits at most `limit` for it; a late result is dropped
/// when it comes.
fn within<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let (done, result) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("pulse-native-connect".into())
        .spawn(move || {
            let _ = done.send(work());
        })?;
    match result.recv_timeout(limit) {
        Ok(result) => result,
        Err(RecvTimeoutError::Timeout) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "connecting took too long",
        )),
        Err(RecvTimeoutError::Disconnected) => Err(io::Error::other(
            "the connecting thread ended without a result",
        )),
    }
}

impl ReadTimeout for UnixStream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        UnixStream::set_read_timeout(self, timeout)
    }

    fn read_timeout(&self) -> io::Result<Option<Duration>> {
        UnixStream::read_timeout(self)
    }
}

/// Shuts a connection's socket down from any thread, which wakes a reader blocked on it.
///
/// After [`ShutdownHandle::shutdown`] the blocked call returns an error (typically
/// [`Error::Io`] with `UnexpectedEof`) and every later request on the connection fails.
#[derive(Debug)]
pub struct ShutdownHandle(UnixStream);

impl ShutdownHandle {
    /// Closes the socket in both directions.
    pub fn shutdown(&self) -> io::Result<()> {
        self.0.shutdown(Shutdown::Both)
    }
}

impl Connection<UnixStream> {
    /// A handle that can shut this connection down from another thread. For a record stream,
    /// take it from [`crate::RecordStream::connection`] before moving the stream away.
    pub fn shutdown_handle(&self) -> io::Result<ShutdownHandle> {
        self.get_ref().try_clone().map(ShutdownHandle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let map: HashMap<String, OsString> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), OsString::from(v)))
            .collect();
        move |name| map.get(name).cloned()
    }

    fn all(_: &Path) -> bool {
        true
    }

    /// Files by path; each read records the limit it asked for and honours it.
    struct Files {
        content: HashMap<PathBuf, Vec<u8>>,
        asked: std::cell::RefCell<Vec<(PathBuf, usize)>>,
    }

    impl Files {
        fn new(files: &[(&str, &str)]) -> Self {
            Files {
                content: files
                    .iter()
                    .map(|(p, c)| (PathBuf::from(p), c.as_bytes().to_vec()))
                    .collect(),
                asked: Default::default(),
            }
        }

        fn read(&self, p: &Path, limit: usize) -> io::Result<Vec<u8>> {
            self.asked.borrow_mut().push((p.to_path_buf(), limit));
            let mut bytes = self
                .content
                .get(p)
                .cloned()
                .ok_or(io::ErrorKind::NotFound)?;
            bytes.truncate(limit);
            Ok(bytes)
        }
    }

    fn no_files(_: &Path, _: usize) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::NotFound.into())
    }

    fn found(
        vars: &[(&str, &str)],
        exists: impl Fn(&Path) -> bool,
        files: &Files,
    ) -> Result<Discovery> {
        discover(env(vars), exists, |p, n| files.read(p, n))
    }

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    const ID: &str = "/etc/machine-id";

    #[test]
    fn pulse_server_is_used_alone_and_unsupported_entries_are_skipped() {
        let files = Files::new(&[
            (ID, "abc\n"),
            ("/etc/pulse/client.conf", "default-server = /cfg/native\n"),
        ]);
        let vars = [
            (
                "PULSE_SERVER",
                " unix:/srv/a  tcp:box:4713 /srv/b tcp4:1.2.3.4 tcp6:[::1] box {abc}unix:/srv/c \
                 {other}/srv/d {abc}tcp:box relative unix:rel unix: {abc /srv/e",
            ),
            ("PULSE_RUNTIME_PATH", "/run/rt"),
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ];
        let d = found(&vars, all, &files).unwrap();
        assert_eq!(d.sockets, paths(&["/srv/a", "/srv/b", "/srv/c", "/srv/e"]));
    }

    #[test]
    fn a_pulse_server_without_usable_entries_is_an_error_naming_it() {
        let files = Files::new(&[(ID, "abc")]);
        for value in [
            "tcp:box:4713",
            "tcp4:127.0.0.1 tcp6:[::1]:4713 box",
            "{other}unix:/srv/a",
            "{abc}tcp:box",
            "unix:relative",
            "{abc",
        ] {
            let vars = [
                ("PULSE_SERVER", value),
                ("XDG_RUNTIME_DIR", "/run/user/1000"),
            ];
            let e = found(&vars, all, &files).unwrap_err();
            assert!(
                matches!(e, Error::UnsupportedServer(ref v) if v == value),
                "{value}: {e:?}"
            );
        }
    }

    #[test]
    fn machine_id_prefixes_need_a_readable_matching_id() {
        let vars = [("PULSE_SERVER", "{abc}/srv/a /srv/b")];
        let with_id = |id: &str| Files::new(&[(ID, id)]);
        let sockets = |files: &Files| found(&vars, all, files).unwrap().sockets;
        assert_eq!(sockets(&with_id("abc")), paths(&["/srv/a", "/srv/b"]));
        assert_eq!(sockets(&with_id("  abc\n\n")), paths(&["/srv/a", "/srv/b"]));
        assert_eq!(sockets(&with_id("abcd")), paths(&["/srv/b"]));
        assert_eq!(sockets(&with_id("ab")), paths(&["/srv/b"]));
        assert_eq!(sockets(&Files::new(&[])), paths(&["/srv/b"]));
        let empty_id = Files::new(&[(ID, "\n")]);
        let e = found(&[("PULSE_SERVER", "{}/srv/a")], all, &empty_id).unwrap_err();
        assert!(matches!(e, Error::UnsupportedServer(_)), "{e:?}");
    }

    #[test]
    fn machine_id_is_read_only_for_prefixed_lists_and_with_a_small_limit() {
        let files = Files::new(&[(ID, "abc")]);
        found(&[("PULSE_SERVER", "/srv/a")], all, &files).unwrap();
        assert!(files.asked.borrow().iter().all(|(p, _)| p != Path::new(ID)));
        found(&[("PULSE_SERVER", "{abc}/srv/a")], all, &files).unwrap();
        let asked = files.asked.borrow();
        let limits: Vec<_> = asked.iter().filter(|(p, _)| p == Path::new(ID)).collect();
        assert_eq!(limits, [&(PathBuf::from(ID), MAX_MACHINE_ID_LEN)]);
    }

    #[test]
    fn without_pulse_server_the_local_candidates_come_in_order() {
        let files = Files::new(&[(
            "/etc/pulse/client.conf",
            "default-server = unix:/cfg/a tcp:box /cfg/b",
        )]);
        let vars = [
            ("PULSE_RUNTIME_PATH", "/run/rt/"),
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ];
        let want = paths(&[
            "/cfg/a",
            "/cfg/b",
            "/run/rt/native",
            "/run/user/1000/pulse/native",
            "/var/run/pulse/native",
        ]);
        assert_eq!(found(&vars, all, &files).unwrap().sockets, want);
        for blank in ["", "   ", "\t\n"] {
            let mut with_blank = vars.to_vec();
            with_blank.push(("PULSE_SERVER", blank));
            assert_eq!(found(&with_blank, all, &files).unwrap().sockets, want);
        }
        let none = Files::new(&[]);
        assert_eq!(
            found(&[], all, &none).unwrap().sockets,
            paths(&["/var/run/pulse/native"])
        );
    }

    #[test]
    fn a_default_server_with_only_unsupported_entries_falls_through() {
        let files = Files::new(&[("/etc/pulse/client.conf", "default-server = tcp:box")]);
        let d = found(&[("XDG_RUNTIME_DIR", "/run/user/1000")], all, &files).unwrap();
        assert_eq!(
            d.sockets,
            paths(&["/run/user/1000/pulse/native", "/var/run/pulse/native"])
        );
    }

    #[test]
    fn the_first_existing_client_config_is_the_only_one_read() {
        let conf = |name: &str| format!("default-server = /from/{name}\ncookie-file = /c/{name}");
        let (env_conf, xdg, home, system) =
            (conf("env"), conf("xdg"), conf("home"), conf("system"));
        let files = Files::new(&[
            ("/x/client.conf", &env_conf),
            ("/cfg/pulse/client.conf", &xdg),
            ("/h/.config/pulse/client.conf", &home),
            ("/etc/pulse/client.conf", &system),
        ]);
        let first = |vars: &[(&str, &str)], exists: &dyn Fn(&Path) -> bool| {
            let d = found(vars, exists, &files).unwrap();
            (d.sockets[0].clone(), d.cookies[0].clone())
        };
        let full = [
            ("PULSE_CLIENTCONFIG", "/x/client.conf"),
            ("XDG_CONFIG_HOME", "/cfg"),
            ("HOME", "/h"),
        ];
        let pick = |name: &str| {
            (
                PathBuf::from(format!("/from/{name}")),
                PathBuf::from(format!("/c/{name}")),
            )
        };
        assert_eq!(first(&full, &all), pick("env"));
        assert_eq!(first(&full[1..], &all), pick("xdg"));
        assert_eq!(first(&full[2..], &all), pick("home"));
        assert_eq!(first(&[], &all), pick("system"));
        let no_env_file = |p: &Path| p != Path::new("/x/client.conf");
        assert_eq!(first(&full, &no_env_file), pick("xdg"));
        let relative = [("PULSE_CLIENTCONFIG", "x/client.conf"), ("HOME", "/h")];
        assert_eq!(first(&relative, &all), pick("home"));
    }

    #[test]
    fn an_unreadable_or_oversized_config_is_ignored_and_reads_are_capped() {
        let big = format!("default-server = /big\n{}", "#".repeat(MAX_CONFIG_LEN));
        let at_cap = format!("default-server = /cap\n{}", "#".repeat(MAX_CONFIG_LEN - 22));
        assert_eq!(at_cap.len(), MAX_CONFIG_LEN);
        for (content, want) in [(big.as_str(), None), (at_cap.as_str(), Some("/cap"))] {
            let files = Files::new(&[("/etc/pulse/client.conf", content)]);
            let d = found(&[], all, &files).unwrap();
            assert_eq!(d.sockets.len(), 1 + usize::from(want.is_some()));
            if let Some(want) = want {
                assert_eq!(d.sockets[0], PathBuf::from(want));
            }
            let asked = files.asked.borrow();
            assert_eq!(
                asked.as_slice(),
                [(PathBuf::from("/etc/pulse/client.conf"), MAX_CONFIG_LEN + 1)]
            );
        }
        let d = discover(env(&[]), all, no_files).unwrap();
        assert_eq!(d.sockets, paths(&["/var/run/pulse/native"]));
    }

    #[test]
    fn config_parsing_reads_two_keys_and_ignores_the_rest() {
        let text = "\
; comment\n\
# default-server = /commented\n\
   ; indented comment = /x\n\
.include /etc/pulse/other.conf\n\
autospawn = no\n\
default-server=/first\n\
  default-server   =   unix:/second other  \n\
cookie-file\t=\t/c/cookie\n\
cookie-file = relative\n\
no equals sign\n\
default-sink = x\n";
        let config = ClientConfig::parse(text);
        assert_eq!(config.default_server.as_deref(), Some("unix:/second other"));
        assert_eq!(
            config.cookie_file, None,
            "the last, relative value wins and is dropped"
        );
        let config = ClientConfig::parse("cookie-file = /c/a\ndefault-server =\n");
        assert_eq!(config.cookie_file, Some(PathBuf::from("/c/a")));
        assert_eq!(config.default_server, None);
        assert_eq!(ClientConfig::parse(""), ClientConfig::default());
        assert_eq!(
            ClientConfig::parse("\u{0}\u{fffd}=="),
            ClientConfig::default()
        );
    }

    #[test]
    fn missing_candidates_are_skipped_not_fatal() {
        let files = Files::new(&[]);
        let vars = [
            ("PULSE_SERVER", "unix:/srv/a /srv/b"),
            ("PULSE_COOKIE", "/c/cookie"),
            ("HOME", "/h"),
        ];
        let d = found(&vars, |p| p == Path::new("/srv/b"), &files).unwrap();
        assert_eq!(
            d,
            Discovery {
                sockets: paths(&["/srv/b"]),
                cookies: vec![]
            }
        );
        let d = found(&vars, |_| false, &files).unwrap();
        assert_eq!(d, Discovery::default());
        let local = [("XDG_RUNTIME_DIR", "/run/user/1000")];
        let d = found(&local, |p| p.starts_with("/var"), &files).unwrap();
        assert_eq!(d.sockets, paths(&["/var/run/pulse/native"]));
    }

    #[test]
    fn empty_and_relative_variables_are_ignored() {
        let files = Files::new(&[]);
        let d = found(
            &[
                ("PULSE_RUNTIME_PATH", ""),
                ("XDG_RUNTIME_DIR", "run"),
                ("PULSE_COOKIE", "cookie"),
                ("HOME", "h"),
            ],
            all,
            &files,
        )
        .unwrap();
        assert_eq!(
            d,
            Discovery {
                sockets: paths(&["/var/run/pulse/native"]),
                cookies: vec![]
            }
        );
    }

    #[test]
    fn duplicate_candidates_are_tried_once() {
        let files = Files::new(&[(
            "/etc/pulse/client.conf",
            "default-server = /run/rt/native /run/rt/native",
        )]);
        let d = found(&[("PULSE_RUNTIME_PATH", "/run/rt")], all, &files).unwrap();
        assert_eq!(
            d.sockets,
            paths(&["/run/rt/native", "/var/run/pulse/native"])
        );
        let d = found(
            &[("PULSE_SERVER", "/srv/a unix:/srv/a /srv/a")],
            all,
            &files,
        )
        .unwrap();
        assert_eq!(d.sockets, paths(&["/srv/a"]));
    }

    #[test]
    fn cookie_candidates_come_in_documented_order() {
        let files = Files::new(&[("/cfg/pulse/client.conf", "cookie-file = /c/conf")]);
        let vars = [
            ("PULSE_COOKIE", "/c/env"),
            ("XDG_CONFIG_HOME", "/cfg"),
            ("HOME", "/h"),
        ];
        let d = found(&vars, all, &files).unwrap();
        assert_eq!(
            d.cookies,
            paths(&["/c/env", "/c/conf", "/cfg/pulse/cookie", "/h/.pulse-cookie"])
        );
        let d = found(&vars[2..], all, &Files::new(&[])).unwrap();
        assert_eq!(
            d.cookies,
            paths(&["/h/.config/pulse/cookie", "/h/.pulse-cookie"])
        );
        let d = found(&vars, |p| p.ends_with(".pulse-cookie"), &files).unwrap();
        assert_eq!(d.cookies, paths(&["/h/.pulse-cookie"]));
    }

    #[test]
    fn cookie_loading_skips_unreadable_and_short_files_and_asks_for_cookie_len() {
        let candidates = paths(&["/bad", "/short", "/good", "/later"]);
        let asked = std::cell::RefCell::new(Vec::new());
        let read = |p: &Path, limit: usize| {
            asked.borrow_mut().push(limit);
            match p.to_str().unwrap() {
                "/bad" => Err(io::Error::from(io::ErrorKind::PermissionDenied)),
                "/short" => Ok(vec![1; COOKIE_LEN - 1]),
                "/good" => Ok(vec![2; COOKIE_LEN + 10]),
                _ => Ok(vec![3; COOKIE_LEN]),
            }
        };
        assert_eq!(load_cookie(&candidates, read), Some(vec![2; COOKIE_LEN]));
        assert!(asked.borrow().iter().all(|&l| l == COOKIE_LEN));
        assert_eq!(load_cookie(&candidates[..2], read), None);
        assert_eq!(
            load_cookie(&candidates[3..], read),
            Some(vec![3; COOKIE_LEN])
        );
        assert_eq!(load_cookie(&[], read), None);
    }

    #[test]
    fn limited_reads_stop_at_the_limit() {
        let dir = temp_dir("read");
        let file = dir.join("f");
        std::fs::write(&file, [7; 10]).unwrap();
        assert_eq!(read_limited(&file, 0).unwrap(), Vec::<u8>::new());
        assert_eq!(read_limited(&file, 9).unwrap(), vec![7; 9]);
        assert_eq!(read_limited(&file, 10).unwrap(), vec![7; 10]);
        assert_eq!(read_limited(&file, 11).unwrap(), vec![7; 10]);
        assert!(read_limited(&dir.join("missing"), 5).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn work_that_outlasts_its_limit_times_out_and_quick_work_returns() {
        use std::time::Instant;
        let started = Instant::now();
        let e = within(Duration::from_millis(20), || {
            std::thread::sleep(Duration::from_millis(500));
            Ok(1)
        })
        .unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_millis(400));
        assert_eq!(within(Duration::from_secs(5), || Ok(2)).unwrap(), 2);
        let e = within(Duration::from_secs(5), || {
            Err::<(), _>(io::Error::from(io::ErrorKind::ConnectionRefused))
        })
        .unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::ConnectionRefused);
        let e = within(Duration::from_secs(5), || -> io::Result<()> {
            panic!("gone")
        })
        .unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::Other);
    }

    #[test]
    fn no_reachable_socket_lists_every_path_tried() {
        let dir = temp_dir("none");
        let tried = vec![dir.join("a"), dir.join("b")];
        let e = connect_any(&tried, None, "x").unwrap_err();
        assert!(matches!(e, Error::NoServer(ref t) if *t == tried), "{e:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn connects_past_a_dead_socket_to_a_live_one() {
        use crate::test_util::*;
        use std::io::{Read, Write};
        use std::os::unix::net::UnixListener;

        let dir = temp_dir("live");
        let live = dir.join("live");
        let listener = UnixListener::bind(&live).unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut first = [0u8; 40];
            s.read_exact(&mut first).unwrap();
            s.write_all(&auth_reply(35)).unwrap();
            s.write_all(&reply(1, |w| {
                w.put_u32(9);
            }))
            .unwrap();
            let mut rest = Vec::new();
            s.read_to_end(&mut rest).unwrap();
            first
        });
        let conn = connect_any(&[dir.join("dead"), live], None, "x").unwrap();
        assert_eq!(conn.client_index(), 9);
        drop(conn);
        let first = server.join().unwrap();
        assert_eq!(&first[20..25], &[b'L', 0, 0, 0, 8]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_silent_server_times_out_the_handshake_and_a_live_one_leaves_no_timeout() {
        use crate::test_util::*;
        use std::io::{Read, Write};
        use std::os::unix::net::UnixListener;
        use std::time::Instant;

        let dir = temp_dir("within");
        let silent = dir.join("silent");
        let listener = UnixListener::bind(&silent).unwrap();
        let started = Instant::now();
        let e = connect_any_within(
            std::slice::from_ref(&silent),
            None,
            "x",
            Some(Duration::from_millis(50)),
        )
        .unwrap_err();
        assert!(
            matches!(e, Error::Io(ref io) if matches!(io.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)),
            "{e:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        drop(listener);

        let live = dir.join("live");
        let listener = UnixListener::bind(&live).unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut first = [0u8; 40];
            s.read_exact(&mut first).unwrap();
            s.write_all(&auth_reply(35)).unwrap();
            s.write_all(&reply(1, |w| {
                w.put_u32(3);
            }))
            .unwrap();
            let mut rest = Vec::new();
            s.read_to_end(&mut rest).unwrap();
        });
        let conn = connect_any_within(&[live], None, "x", Some(Duration::from_secs(5))).unwrap();
        assert_eq!(conn.client_index(), 3);
        assert_eq!(conn.get_ref().read_timeout().unwrap(), None);
        assert_eq!(conn.get_ref().write_timeout().unwrap(), None);
        drop(conn);
        server.join().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pn-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn paired() -> (Connection<UnixStream>, UnixStream) {
        use crate::test_util::*;
        use std::io::Write;
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        theirs.write_all(&auth_reply(35)).unwrap();
        theirs
            .write_all(&reply(1, |w| {
                w.put_u32(9);
            }))
            .unwrap();
        (Connection::handshake(ours, "x", None).unwrap(), theirs)
    }

    #[test]
    fn timed_wait_on_a_socket_resumes_a_half_sent_packet_and_restores_the_timeout() {
        use crate::Event;
        use crate::test_util::*;
        use std::io::Write;

        let (mut conn, mut theirs) = paired();
        let before = Some(Duration::from_secs(7));
        conn.get_ref().set_read_timeout(before).unwrap();
        assert_eq!(
            conn.next_event_timeout(Duration::from_millis(5)).unwrap(),
            None
        );
        assert_eq!(conn.next_event_timeout(Duration::ZERO).unwrap(), None);

        let packet = data(3, &[1, 2, 3]);
        for cut in [0, 1, 19, 20, 21] {
            theirs.write_all(&packet[..cut]).unwrap();
            assert_eq!(
                conn.next_event_timeout(Duration::from_millis(5)).unwrap(),
                None
            );
            theirs.write_all(&packet[cut..]).unwrap();
            let e = conn.next_event_timeout(Duration::from_secs(5)).unwrap();
            assert!(
                matches!(e, Some(Event::Data { channel: 3, ref payload, .. }) if payload == &[1, 2, 3]),
                "cut {cut}: {e:?}"
            );
        }
        assert_eq!(conn.get_ref().read_timeout().unwrap(), before);
    }

    #[test]
    fn shutdown_handle_wakes_a_blocked_reader() {
        let (mut conn, _theirs) = paired();
        let stop = conn.shutdown_handle().unwrap();
        let reader = std::thread::spawn(move || conn.next_event());
        std::thread::sleep(Duration::from_millis(20));
        stop.shutdown().unwrap();
        assert!(matches!(reader.join().unwrap(), Err(Error::Io(_))));
    }
}
