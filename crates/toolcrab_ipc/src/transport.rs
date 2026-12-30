//! The byte stream under the protocol: where the app listens and how a client reaches it.

#[cfg(any(unix, windows, test))]
use std::ffi::OsStr;
use std::fmt;
use std::io;
#[cfg(any(unix, windows, test))]
use std::path::Path;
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

/// How the server treats a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trust {
    /// Each request is taken as the caller it claims to be.
    Trusted,
    /// Each request counts as an unnamed agent, whatever it claims.
    #[cfg_attr(
        not(any(unix, windows)),
        allow(
            dead_code,
            reason = "only `judge` gives it, and `judge` needs the peer facts that Unix and Windows tell"
        )
    )]
    Untrusted,
    /// Closed without an answer.
    Close,
}

/// The process at the other end of a connection; `None` where a fact could not be read.
#[cfg(any(unix, windows, test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Peer {
    pub(crate) uid: Option<u32>,
    /// Its program file, canonicalized.
    pub(crate) program: Option<PathBuf>,
    /// Whether its program file holds our program's bytes.
    pub(crate) same_content: SameContent,
}

/// The bytes of the peer's running program file against ours.
#[cfg(any(unix, windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SameContent {
    Yes,
    /// Other bytes, or a file that could not be read to the end.
    #[cfg_attr(
        not(any(target_os = "linux", test)),
        expect(
            dead_code,
            reason = "only Linux compares the bytes, for an AppImage; elsewhere the content is never checked"
        )
    )]
    No,
    NotChecked,
}

/// Another user is closed out; our own program (`own_program`, canonicalized) is trusted, by
/// its path or by its bytes ([`Peer::same_content`]), and with `debug` so is a program of the same
/// file name; anything else or unknown is not.
#[cfg(any(unix, windows, test))]
pub(crate) fn judge(peer: &Peer, own_uid: u32, own_program: Option<&Path>, debug: bool) -> Trust {
    match peer.uid {
        Some(uid) if uid != own_uid => return Trust::Close,
        Some(_) => {}
        None => return Trust::Untrusted,
    }
    let (Some(theirs), Some(ours)) = (peer.program.as_deref(), own_program) else {
        return Trust::Untrusted;
    };
    let same_name = match (theirs.file_name(), ours.file_name()) {
        (Some(theirs), Some(ours)) => same(theirs, ours),
        _ => false,
    };
    if same(theirs.as_os_str(), ours.as_os_str())
        || peer.same_content == SameContent::Yes
        || (debug && same_name)
    {
        Trust::Trusted
    } else {
        Trust::Untrusted
    }
}

/// Whether the peer's program bytes must be read: it is our user's, both programs are known
/// and their paths differ, and we run from an AppImage (`in_appimage`), where each run mounts
/// its own copy of the same program under another path.
#[cfg(any(unix, test))]
pub(crate) fn wants_content(
    peer: &Peer,
    own_uid: u32,
    own_program: Option<&Path>,
    in_appimage: bool,
) -> bool {
    in_appimage
        && peer.uid == Some(own_uid)
        && match (peer.program.as_deref(), own_program) {
            (Some(theirs), Some(ours)) => !same(theirs.as_os_str(), ours.as_os_str()),
            _ => false,
        }
}

/// Whether the open files `a` and `b` hold the same bytes: their sizes first, then chunk by
/// chunk, so a different file is mostly told apart without reading it.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn same_bytes(mut a: std::fs::File, mut b: std::fs::File) -> io::Result<bool> {
    use std::io::Read;
    fn fill(file: &mut std::fs::File, buffer: &mut [u8]) -> io::Result<usize> {
        let mut filled = 0;
        while filled < buffer.len() {
            match file.read(&mut buffer[filled..])? {
                0 => break,
                read => filled += read,
            }
        }
        Ok(filled)
    }
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    let (mut x, mut y) = (vec![0; 1 << 16], vec![0; 1 << 16]);
    loop {
        let (n, m) = (fill(&mut a, &mut x)?, fill(&mut b, &mut y)?);
        if x[..n] != y[..m] {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
    }
}

/// What identifies a file's content as `fstat` sees it through one open handle: any write
/// changes `ctime`, which a user cannot set back.
#[cfg(any(unix, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileKey {
    pub(crate) device: u64,
    pub(crate) inode: u64,
    pub(crate) size: u64,
    pub(crate) modified: (i64, i64),
    pub(crate) changed: (i64, i64),
}

/// The key of the open `file`, read from that same handle.
#[cfg(unix)]
#[cfg_attr(
    not(any(target_os = "linux", test)),
    expect(
        dead_code,
        reason = "only Linux compares the bytes of program files, for an AppImage"
    )
)]
pub(crate) fn file_key(file: &std::fs::File) -> io::Result<FileKey> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok(FileKey {
        device: meta.dev(),
        inode: meta.ino(),
        size: meta.size(),
        modified: (meta.mtime(), meta.mtime_nsec()),
        changed: (meta.ctime(), meta.ctime_nsec()),
    })
}

/// The last few verdicts of comparing bytes against our program, by the peer file's [`FileKey`].
#[cfg(any(unix, test))]
#[derive(Default)]
pub(crate) struct ContentCache(std::sync::Mutex<std::collections::VecDeque<(FileKey, bool)>>);

#[cfg(any(unix, test))]
#[cfg_attr(
    not(any(target_os = "linux", test)),
    expect(
        dead_code,
        reason = "only Linux compares the bytes of program files; the other Unixes hand an unused cache through"
    )
)]
impl ContentCache {
    /// How many files it remembers; the oldest goes first.
    const SIZE: usize = 8;

    /// The verdict remembered for `key`, else `compare`'s, remembered when it could be read.
    pub(crate) fn verdict(
        &self,
        key: FileKey,
        compare: impl FnOnce() -> io::Result<bool>,
    ) -> io::Result<bool> {
        let known = |entries: &std::collections::VecDeque<(FileKey, bool)>| {
            entries.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
        };
        if let Some(verdict) = known(&self.0.lock().unwrap()) {
            return Ok(verdict);
        }
        let verdict = compare()?;
        let mut entries = self.0.lock().unwrap();
        if known(&entries).is_none() {
            if entries.len() == Self::SIZE {
                entries.pop_front();
            }
            entries.push_back((key, verdict));
        }
        Ok(verdict)
    }
}

/// Whether two paths or file names are the same; on Windows letter case does not count.
#[cfg(any(unix, windows, test))]
fn same(a: &OsStr, b: &OsStr) -> bool {
    match (cfg!(windows), a.to_str(), b.to_str()) {
        (true, Some(a), Some(b)) => a.to_lowercase() == b.to_lowercase(),
        _ => a == b,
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
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};

    use anyhow::{Context, Result};

    use super::{
        ContentCache, Endpoint, Peer, SameContent, Trust, judge, unsupported, wants_content,
    };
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

    /// Wakes a blocked [`Listener::accept`] with one connection of our own.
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
    /// run is replaced; if a live instance answers on it, the error is an [`AlreadyRunning`].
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

    /// Removes what [`listen`] left behind, once the listener is gone.
    pub(crate) fn remove(endpoint: &Endpoint) {
        if let Endpoint::UnixPath(path) = endpoint {
            let _ = fs::remove_file(path);
        }
    }

    pub(super) fn user_id() -> io::Result<String> {
        Err(unsupported())
    }

    /// Judges each connection's peer against our user and program, both read now.
    pub(crate) fn checker() -> impl Fn(&Stream) -> Trust + Send + Sync + 'static {
        // SAFETY: `geteuid` has no preconditions and cannot fail.
        let uid = unsafe { libc::geteuid() };
        let program = own_program();
        let in_appimage = toolcrab_platform::own_appimage().is_some();
        let cache = ContentCache::default();
        move |stream| {
            judge(
                &peer(stream, uid, program.as_deref(), in_appimage, &cache),
                uid,
                program.as_deref(),
                cfg!(debug_assertions),
            )
        }
    }

    /// Our program, read as a peer's is ([`program_of`]), else from `current_exe`.
    fn own_program() -> Option<PathBuf> {
        libc::pid_t::try_from(std::process::id())
            .ok()
            .and_then(program_of)
            .or_else(|| std::env::current_exe().ok())
            .and_then(|path| fs::canonicalize(path).ok())
    }

    /// The user and the program of the process at the other end of `stream`, and its program's
    /// bytes against ours where [`wants_content`] asks.
    fn peer(
        stream: &Stream,
        own_uid: u32,
        own: Option<&Path>,
        in_appimage: bool,
        cache: &ContentCache,
    ) -> Peer {
        let (uid, pid) = credentials(stream);
        let pid = pid.filter(|pid| *pid > 0);
        let program = pid
            .and_then(program_of)
            .and_then(|path| fs::canonicalize(path).ok());
        let mut peer = Peer {
            uid,
            program,
            same_content: SameContent::NotChecked,
        };
        if let Some(pid) = pid
            && wants_content(&peer, own_uid, own, in_appimage)
        {
            peer.same_content = content_of(pid, cache);
        }
        peer
    }

    /// The running program file of `pid` against ours, each read through one open handle; the
    /// verdict for a file already compared comes from `cache`, keyed by that same handle.
    #[cfg(target_os = "linux")]
    fn content_of(pid: libc::pid_t, cache: &ContentCache) -> SameContent {
        let same = fs::File::open(format!("/proc/{pid}/exe")).and_then(|theirs| {
            cache.verdict(super::file_key(&theirs)?, || {
                super::same_bytes(theirs, fs::File::open("/proc/self/exe")?)
            })
        });
        if matches!(same, Ok(true)) {
            SameContent::Yes
        } else {
            SameContent::No
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn content_of(_: libc::pid_t, _: &ContentCache) -> SameContent {
        SameContent::NotChecked
    }

    /// The peer's effective user id and process id.
    #[cfg(target_os = "macos")]
    fn credentials(stream: &Stream) -> (Option<u32>, Option<libc::pid_t>) {
        let fd = stream.as_raw_fd();
        let (mut uid, mut gid) = (0, 0);
        // SAFETY: both out-pointers are valid for writes.
        let uid = (unsafe { libc::getpeereid(fd, &mut uid, &mut gid) } == 0).then_some(uid);
        let mut pid: libc::pid_t = 0;
        let mut len = size_of::<libc::pid_t>() as libc::socklen_t;
        // SAFETY: `pid` is writable for `len` bytes.
        let got_pid = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_LOCAL,
                libc::LOCAL_PEERPID,
                (&raw mut pid).cast(),
                &mut len,
            )
        } == 0;
        (uid, got_pid.then_some(pid))
    }

    /// The peer's effective user id and process id, as of its `connect`.
    #[cfg(target_os = "linux")]
    fn credentials(stream: &Stream) -> (Option<u32>, Option<libc::pid_t>) {
        let mut cred = libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut len = size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: `cred` is writable for `len` bytes.
        let ok = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&raw mut cred).cast(),
                &mut len,
            )
        } == 0;
        if ok {
            (Some(cred.uid), Some(cred.pid))
        } else {
            (None, None)
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    fn credentials(_: &Stream) -> (Option<u32>, Option<libc::pid_t>) {
        (None, None)
    }

    #[cfg(target_os = "macos")]
    fn program_of(pid: libc::pid_t) -> Option<PathBuf> {
        use std::os::unix::ffi::OsStrExt;
        let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: the buffer is writable for its length.
        let length =
            unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
        let length = usize::try_from(length).ok().filter(|length| *length > 0)?;
        Some(std::ffi::OsStr::from_bytes(&buffer[..length]).into())
    }

    #[cfg(target_os = "linux")]
    fn program_of(pid: libc::pid_t) -> Option<PathBuf> {
        fs::read_link(format!("/proc/{pid}/exe")).ok()
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    fn program_of(_: libc::pid_t) -> Option<PathBuf> {
        None
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_connection_of_our_own_is_seen_as_us() {
            let dir = crate::test_dir("peer");
            let endpoint = Endpoint::UnixPath(dir.join("t.sock"));
            let listener = listen(&endpoint).unwrap();
            let _client = connect(&endpoint).unwrap();
            let accepted = listener.accept().unwrap();
            let (uid, pid) = credentials(&accepted);
            // SAFETY: `geteuid` has no preconditions and cannot fail.
            assert_eq!(uid, Some(unsafe { libc::geteuid() }));
            assert_eq!(pid, libc::pid_t::try_from(std::process::id()).ok());
            let own = own_program();
            assert!(own.is_some());
            assert_eq!(
                peer(
                    &accepted,
                    uid.unwrap(),
                    own.as_deref(),
                    true,
                    &ContentCache::default()
                ),
                Peer {
                    uid,
                    program: own.clone(),
                    same_content: SameContent::NotChecked,
                },
                "the same path needs no content check"
            );
            assert_eq!(checker()(&accepted), Trust::Trusted);
        }
    }
}

/// Stand-ins where no transport exists yet: every call fails, so no value is ever made.
#[cfg(not(any(unix, windows)))]
mod none {
    use std::io;
    use std::time::Duration;

    use anyhow::Result;

    use super::{Endpoint, Trust, unsupported};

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

    pub(crate) fn checker() -> impl Fn(&Stream) -> Trust + Send + Sync + 'static {
        |_| Trust::Trusted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(uid: u32, program: &str) -> Peer {
        Peer {
            uid: Some(uid),
            program: Some(PathBuf::from(program)),
            same_content: SameContent::NotChecked,
        }
    }

    const OURS: &str = "/opt/toolcrab/bin/toolcrab";

    fn verdict(peer: &Peer, debug: bool) -> Trust {
        judge(peer, 501, Some(Path::new(OURS)), debug)
    }

    #[test]
    fn our_own_program_is_trusted() {
        for debug in [false, true] {
            assert_eq!(verdict(&facts(501, OURS), debug), Trust::Trusted);
        }
    }

    #[test]
    fn another_program_is_not_trusted() {
        for debug in [false, true] {
            assert_eq!(
                verdict(&facts(501, "/usr/bin/python3"), debug),
                Trust::Untrusted
            );
        }
    }

    #[test]
    fn a_program_of_our_file_name_elsewhere_is_trusted_only_in_debug() {
        let dev = facts(501, "/Applications/Toolcrab.app/Contents/MacOS/toolcrab");
        assert_eq!(verdict(&dev, false), Trust::Untrusted);
        assert_eq!(verdict(&dev, true), Trust::Trusted);
    }

    #[test]
    fn another_user_is_closed_out_even_with_our_program() {
        for debug in [false, true] {
            assert_eq!(verdict(&facts(0, OURS), debug), Trust::Close);
            assert_eq!(verdict(&facts(502, "/usr/bin/nc"), debug), Trust::Close);
        }
    }

    #[test]
    fn unknown_facts_are_not_trusted_and_not_closed() {
        let no_program = Peer {
            uid: Some(501),
            program: None,
            same_content: SameContent::NotChecked,
        };
        let no_user = Peer {
            uid: None,
            program: Some(OURS.into()),
            same_content: SameContent::NotChecked,
        };
        for debug in [false, true] {
            assert_eq!(verdict(&no_program, debug), Trust::Untrusted);
            assert_eq!(verdict(&no_user, debug), Trust::Untrusted);
            assert_eq!(judge(&facts(501, OURS), 501, None, debug), Trust::Untrusted);
        }
    }

    #[test]
    fn letter_case_counts_everywhere_but_windows() {
        let ours = Path::new(r"\\?\C:\Program Files\Toolcrab\toolcrab.exe");
        let upper = facts(501, r"\\?\c:\PROGRAM FILES\TOOLCRAB\TOOLCRAB.EXE");
        let renamed = facts(501, r"\\?\D:\dev\TOOLCRAB.EXE");
        let expected = if cfg!(windows) {
            Trust::Trusted
        } else {
            Trust::Untrusted
        };
        assert_eq!(judge(&upper, 501, Some(ours), false), expected);
        assert_eq!(judge(&renamed, 501, Some(ours), true), expected);
        assert_eq!(judge(&renamed, 501, Some(ours), false), Trust::Untrusted);
    }

    const MOUNT_APP: &str = "/tmp/.mount_ToolcAAA/usr/bin/toolcrab";
    const MOUNT_CLI: &str = "/tmp/.mount_ToolcBBB/usr/bin/toolcrab";

    fn with_content(uid: u32, program: &str, same_content: SameContent) -> Peer {
        Peer {
            same_content,
            ..facts(uid, program)
        }
    }

    #[test]
    fn another_appimage_mount_of_our_bytes_is_trusted_and_other_bytes_are_not() {
        let ours = Some(Path::new(MOUNT_APP));
        let judged = |peer: &Peer| judge(peer, 501, ours, false);
        let same = with_content(501, MOUNT_CLI, SameContent::Yes);
        assert_eq!(judged(&same), Trust::Trusted);
        let other = with_content(501, MOUNT_CLI, SameContent::No);
        assert_eq!(
            judged(&other),
            Trust::Untrusted,
            "other bytes or unreadable"
        );
        let unchecked = with_content(501, MOUNT_CLI, SameContent::NotChecked);
        assert_eq!(judged(&unchecked), Trust::Untrusted, "outside an AppImage");
        let other_user = with_content(502, MOUNT_CLI, SameContent::Yes);
        assert_eq!(judged(&other_user), Trust::Close, "another user, as before");
        let no_program = Peer {
            program: None,
            ..with_content(501, MOUNT_CLI, SameContent::Yes)
        };
        assert_eq!(judged(&no_program), Trust::Untrusted);
    }

    #[test]
    fn the_bytes_are_read_only_for_another_path_of_our_user_inside_an_appimage() {
        let ours = Some(Path::new(MOUNT_APP));
        let wants = |peer: &Peer, in_appimage| wants_content(peer, 501, ours, in_appimage);
        assert!(wants(&facts(501, MOUNT_CLI), true));
        assert!(!wants(&facts(501, MOUNT_APP), true), "same path: no check");
        assert!(!wants(&facts(501, MOUNT_CLI), false), "outside an AppImage");
        assert!(!wants(&facts(502, MOUNT_CLI), true), "another user");
        let no_program = Peer {
            program: None,
            ..facts(501, MOUNT_CLI)
        };
        assert!(!wants(&no_program, true), "unreadable peer");
        let no_user = Peer {
            uid: None,
            ..facts(501, MOUNT_CLI)
        };
        assert!(!wants(&no_user, true));
        assert!(!wants_content(&facts(501, MOUNT_CLI), 501, None, true));
    }

    #[test]
    fn files_are_the_same_only_with_the_same_bytes() {
        let dir = crate::test_dir("same-bytes");
        let file = |name: &str, bytes: &[u8]| {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let big: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let mut last_differs = big.clone();
        *last_differs.last_mut().unwrap() ^= 1;
        let mut first_differs = big.clone();
        first_differs[0] ^= 1;
        let paths = [
            file("a", &big),
            file("b", &big),
            file("last", &last_differs),
            file("first", &first_differs),
            file("short", &big[..big.len() - 1]),
            file("empty1", b""),
            file("empty2", b""),
            file("chunk", &big[..1 << 16]),
            file("chunk2", &big[..1 << 16]),
        ];
        let same = |a: usize, b: usize| {
            let open = |i: usize| std::fs::File::open(&paths[i]).unwrap();
            same_bytes(open(a), open(b)).unwrap()
        };
        assert!(same(0, 1), "a copy across several chunks");
        assert!(same(0, 0), "the file itself");
        assert!(!same(0, 2), "the last byte differs");
        assert!(!same(0, 3), "the first byte differs");
        assert!(!same(0, 4), "one byte shorter");
        assert!(same(5, 6), "both empty");
        assert!(!same(5, 0));
        assert!(same(7, 8), "exactly one chunk");
    }

    fn key(inode: u64) -> FileKey {
        FileKey {
            device: 1,
            inode,
            size: 100,
            modified: (10, 0),
            changed: (10, 0),
        }
    }

    /// Asks `cache` about `key`; the compare answers `answer` and counts itself in `reads`.
    fn ask(
        cache: &ContentCache,
        key: FileKey,
        answer: io::Result<bool>,
        reads: &mut u32,
    ) -> io::Result<bool> {
        cache.verdict(key, || {
            *reads += 1;
            answer
        })
    }

    #[test]
    fn the_same_file_is_compared_once_whatever_the_verdict() {
        let cache = ContentCache::default();
        let mut reads = 0;
        for (inode, answer) in [(1, true), (2, false)] {
            assert_eq!(
                ask(&cache, key(inode), Ok(answer), &mut reads).unwrap(),
                answer
            );
            assert_eq!(
                ask(&cache, key(inode), Ok(!answer), &mut reads).unwrap(),
                answer
            );
        }
        assert_eq!(reads, 2);
    }

    #[test]
    fn any_change_of_the_key_compares_again() {
        let base = key(1);
        let changes = [
            FileKey { device: 2, ..base },
            FileKey { inode: 2, ..base },
            FileKey { size: 101, ..base },
            FileKey {
                modified: (10, 1),
                ..base
            },
            FileKey {
                modified: (11, 0),
                ..base
            },
            FileKey {
                changed: (10, 1),
                ..base
            },
            FileKey {
                changed: (11, 0),
                ..base
            },
        ];
        for changed in changes {
            let cache = ContentCache::default();
            let mut reads = 0;
            assert!(ask(&cache, base, Ok(true), &mut reads).unwrap());
            assert!(
                !ask(&cache, changed, Ok(false), &mut reads).unwrap(),
                "{changed:?}"
            );
            assert_eq!(reads, 2, "{changed:?}");
        }
    }

    #[test]
    fn a_failed_read_is_not_remembered() {
        let cache = ContentCache::default();
        let mut reads = 0;
        assert!(ask(&cache, key(1), Err(io::ErrorKind::Other.into()), &mut reads).is_err());
        assert!(ask(&cache, key(1), Ok(true), &mut reads).unwrap());
        assert_eq!(reads, 2);
    }

    #[test]
    fn the_cache_keeps_only_the_newest_files() {
        let cache = ContentCache::default();
        let mut reads = 0;
        let size = ContentCache::SIZE as u64;
        for inode in 0..=size {
            ask(&cache, key(inode), Ok(true), &mut reads).unwrap();
        }
        assert_eq!(reads, size as u32 + 1);
        for inode in 1..=size {
            ask(&cache, key(inode), Ok(true), &mut reads).unwrap();
        }
        assert_eq!(reads, size as u32 + 1, "the newest ones are still known");
        ask(&cache, key(0), Ok(true), &mut reads).unwrap();
        assert_eq!(reads, size as u32 + 2, "the oldest one was dropped");
    }

    #[cfg(unix)]
    #[test]
    fn a_file_key_follows_the_open_file() {
        let dir = crate::test_dir("file-key");
        let path = dir.join("program");
        std::fs::write(&path, b"one").unwrap();
        let first = std::fs::File::open(&path).unwrap();
        let before = file_key(&first).unwrap();
        assert_eq!(
            before,
            file_key(&std::fs::File::open(&path).unwrap()).unwrap()
        );
        assert_eq!(before.size, 3);
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, b"two").unwrap();
        let replaced = file_key(&std::fs::File::open(&path).unwrap()).unwrap();
        assert_ne!(before, replaced, "a new file under the old path");
        let unlinked = file_key(&first).unwrap();
        assert_eq!(
            unlinked.inode, before.inode,
            "the open handle keeps its file"
        );
        assert_ne!(unlinked, before, "unlinking it changed its ctime");
    }
}
