//! Finding and connecting to the local server over its Unix socket.
//!
//! Socket candidates, in order: every `unix:/path` or absolute path in `$PULSE_SERVER`
//! (other forms are skipped), `$PULSE_RUNTIME_PATH/native`, `$XDG_RUNTIME_DIR/pulse/native`.
//! Cookie candidates: `$PULSE_COOKIE`, `$XDG_CONFIG_HOME/pulse/cookie` (or
//! `$HOME/.config/pulse/cookie`), `$HOME/.pulse-cookie`.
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
use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::connection::{COOKIE_LEN, Connection, MIN_TIMEOUT, ReadTimeout};
use crate::error::{Error, Result};

/// Existing socket and cookie candidates, best first.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Discovery {
    /// Socket paths that exist.
    pub sockets: Vec<PathBuf>,
    /// Cookie files that exist.
    pub cookies: Vec<PathBuf>,
}

/// Lists the candidates `env` points to and keeps those `exists` confirms. Empty and relative
/// variables are ignored.
pub fn discover(
    env: impl Fn(&str) -> Option<OsString>,
    exists: impl Fn(&Path) -> bool,
) -> Discovery {
    let var = |name: &str| env(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let mut sockets = Vec::new();
    if let Some(servers) = env("PULSE_SERVER") {
        for entry in servers.to_string_lossy().split_whitespace() {
            let path = Path::new(entry.strip_prefix("unix:").unwrap_or(entry));
            if path.is_absolute() {
                sockets.push(path.to_path_buf());
            }
        }
    }
    sockets.extend(var("PULSE_RUNTIME_PATH").map(|p| p.join("native")));
    sockets.extend(var("XDG_RUNTIME_DIR").map(|p| p.join("pulse").join("native")));

    let home = var("HOME");
    let mut cookies: Vec<PathBuf> = var("PULSE_COOKIE").into_iter().collect();
    match var("XDG_CONFIG_HOME") {
        Some(config) => cookies.push(config.join("pulse").join("cookie")),
        None => cookies.extend(home.as_ref().map(|h| h.join(".config/pulse/cookie"))),
    }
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
    Discovery {
        sockets: keep(sockets),
        cookies: keep(cookies),
    }
}

/// The first cookie `read` returns at least [`COOKIE_LEN`] bytes for, cut to that length.
pub fn load_cookie(
    candidates: &[PathBuf],
    read: impl Fn(&Path) -> io::Result<Vec<u8>>,
) -> Option<Vec<u8>> {
    candidates.iter().find_map(|p| {
        let mut bytes = read(p).ok()?;
        (bytes.len() >= COOKIE_LEN).then(|| {
            bytes.truncate(COOKIE_LEN);
            bytes
        })
    })
}

/// Connects to the local server found through the process environment and authenticates
/// as `app_name`.
///
/// When no readable cookie of [`COOKIE_LEN`] bytes is found, an empty cookie is sent. Servers
/// that authenticate the client another way (socket credentials, for example) accept that;
/// others reject the handshake with [`Error::Auth`].
pub fn connect(app_name: &str) -> Result<Connection<UnixStream>> {
    let found = discover(|name| std::env::var_os(name), Path::exists);
    let cookie = load_cookie(&found.cookies, |p| std::fs::read(p));
    connect_any(&found.sockets, cookie.as_deref(), app_name)
}

/// Tries each socket in order; a socket that refuses or is missing moves on to the next one,
/// a server that answers but rejects the handshake ends the search with that error.
pub fn connect_any(
    sockets: &[PathBuf],
    cookie: Option<&[u8]>,
    app_name: &str,
) -> Result<Connection<UnixStream>> {
    connect_any_within(sockets, cookie, app_name, None)
}

/// Like [`connect`], but every read and write of the handshake waits at most `timeout`
/// (raised to [`MIN_TIMEOUT`]), so a server that accepts and then stays silent gives
/// [`Error::Io`] of a timeout kind instead of blocking. The connection returned has no
/// read or write timeout.
pub fn connect_timeout(app_name: &str, timeout: Duration) -> Result<Connection<UnixStream>> {
    let found = discover(|name| std::env::var_os(name), Path::exists);
    let cookie = load_cookie(&found.cookies, |p| std::fs::read(p));
    connect_any_within(&found.sockets, cookie.as_deref(), app_name, Some(timeout))
}

/// [`connect_any`] with the handshake limit of [`connect_timeout`].
pub fn connect_any_within(
    sockets: &[PathBuf],
    cookie: Option<&[u8]>,
    app_name: &str,
    timeout: Option<Duration>,
) -> Result<Connection<UnixStream>> {
    let timeout = timeout.map(|t| t.max(MIN_TIMEOUT));
    for path in sockets {
        if let Ok(stream) = UnixStream::connect(path) {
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
/// [`Error::Io`] with `UnexpectedEof`) and every later call on the connection fails.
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

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    const FULL: &[(&str, &str)] = &[
        (
            "PULSE_SERVER",
            "unix:/srv/a /srv/b tcp:host:4713 {abc}unix:/x relative unix:rel",
        ),
        ("PULSE_RUNTIME_PATH", "/run/rt"),
        ("XDG_RUNTIME_DIR", "/run/user/1"),
        ("PULSE_COOKIE", "/c/cookie"),
        ("HOME", "/h"),
    ];

    #[test]
    fn socket_candidates_come_in_documented_order_and_skip_other_forms() {
        let d = discover(env(FULL), all);
        assert_eq!(
            d.sockets,
            paths(&[
                "/srv/a",
                "/srv/b",
                "/run/rt/native",
                "/run/user/1/pulse/native"
            ])
        );
    }

    #[test]
    fn runtime_path_is_joined_with_native() {
        let d = discover(env(&[("PULSE_RUNTIME_PATH", "/run/rt/")]), all);
        assert_eq!(d.sockets, paths(&["/run/rt/native"]));
    }

    #[test]
    fn missing_candidates_are_skipped_not_fatal() {
        let d = discover(env(FULL), |p| {
            p != Path::new("/srv/a") && p != Path::new("/run/rt/native")
        });
        assert_eq!(d.sockets, paths(&["/srv/b", "/run/user/1/pulse/native"]));
        let d = discover(env(FULL), |p| p.ends_with("pulse/native"));
        assert_eq!(d.sockets, paths(&["/run/user/1/pulse/native"]));
        let d = discover(env(FULL), |_| false);
        assert!(d.sockets.is_empty() && d.cookies.is_empty());
    }

    #[test]
    fn unusable_pulse_server_falls_through_to_the_runtime_dir() {
        let d = discover(
            env(&[
                ("PULSE_SERVER", "tcp:remote"),
                ("XDG_RUNTIME_DIR", "/run/user/1"),
            ]),
            all,
        );
        assert_eq!(d.sockets, paths(&["/run/user/1/pulse/native"]));
    }

    #[test]
    fn empty_relative_and_absent_variables_give_nothing() {
        assert_eq!(discover(env(&[]), all), Discovery::default());
        let d = discover(
            env(&[
                ("PULSE_SERVER", ""),
                ("PULSE_RUNTIME_PATH", ""),
                ("XDG_RUNTIME_DIR", "run"),
                ("HOME", "h"),
            ]),
            all,
        );
        assert_eq!(d, Discovery::default());
    }

    #[test]
    fn duplicate_candidates_are_tried_once() {
        let d = discover(
            env(&[
                ("PULSE_SERVER", "/run/rt/native"),
                ("PULSE_RUNTIME_PATH", "/run/rt"),
            ]),
            all,
        );
        assert_eq!(d.sockets, paths(&["/run/rt/native"]));
    }

    #[test]
    fn cookie_candidates_honour_xdg_config_home() {
        let d = discover(env(FULL), all);
        assert_eq!(
            d.cookies,
            paths(&["/c/cookie", "/h/.config/pulse/cookie", "/h/.pulse-cookie"])
        );
        let d = discover(env(&[("XDG_CONFIG_HOME", "/cfg"), ("HOME", "/h")]), all);
        assert_eq!(d.cookies, paths(&["/cfg/pulse/cookie", "/h/.pulse-cookie"]));
        let d = discover(env(&[("XDG_CONFIG_HOME", "/cfg"), ("HOME", "/h")]), |p| {
            p.ends_with(".pulse-cookie")
        });
        assert_eq!(d.cookies, paths(&["/h/.pulse-cookie"]));
    }

    #[test]
    fn cookie_loading_skips_unreadable_and_short_files() {
        let candidates = paths(&["/bad", "/short", "/good", "/later"]);
        let read = |p: &Path| match p.to_str().unwrap() {
            "/bad" => Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            "/short" => Ok(vec![1; COOKIE_LEN - 1]),
            "/good" => Ok(vec![2; COOKIE_LEN + 10]),
            _ => Ok(vec![3; COOKIE_LEN]),
        };
        assert_eq!(load_cookie(&candidates, read), Some(vec![2; COOKIE_LEN]));
        assert_eq!(load_cookie(&candidates[..2], read), None);
        assert_eq!(load_cookie(&[], read), None);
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
        let conn = connect_any_within(&[live], None, "x", Some(Duration::ZERO)).unwrap();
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
