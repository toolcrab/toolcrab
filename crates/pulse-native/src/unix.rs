//! Finding and connecting to the local server over its Unix socket.
//!
//! Socket candidates, in order: every `unix:/path` or absolute path in `$PULSE_SERVER`
//! (other forms are skipped), `$PULSE_RUNTIME_PATH/native`, `$XDG_RUNTIME_DIR/pulse/native`.
//! Cookie candidates: `$PULSE_COOKIE`, `$XDG_CONFIG_HOME/pulse/cookie` (or
//! `$HOME/.config/pulse/cookie`), `$HOME/.pulse-cookie`.

use std::ffi::OsString;
use std::io;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use crate::connection::{COOKIE_LEN, Connection};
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
    for path in sockets {
        if let Ok(stream) = UnixStream::connect(path) {
            return Connection::handshake(stream, app_name, cookie);
        }
    }
    Err(Error::NoServer(sockets.to_vec()))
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

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pn-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
