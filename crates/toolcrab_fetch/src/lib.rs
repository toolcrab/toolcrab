//! Downloads over HTTPS: a file with resume, checked against its size and sha256 before it is
//! installed, a model made of a set of such files ([`set`]), and a small text request
//! ([`Http::get_text`]). Portable: no UI and no per-OS code outside the test helpers
//! (feature `test-support`).

mod http;
pub mod set;
#[cfg(feature = "test-support")]
pub mod testing;

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use sha2::{Digest, Sha256};

pub use http::{
    CONNECT_TIMEOUT, Http, MAX_TEXT_BYTES, READ_IDLE_TIMEOUT, Response, TEXT_ACCEPT, TextResponse,
    USER_AGENT, UreqHttp,
};

/// A file to download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct File<'a> {
    /// The file name inside the target folder.
    pub name: &'a str,
    /// The exact file size.
    pub bytes: u64,
    /// Lowercase hex.
    pub sha256: &'a str,
    pub url: &'a str,
}

/// A downloadable model file of an app catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Model {
    pub id: &'static str,
    /// The file name inside the models folder.
    pub file: &'static str,
    /// The exact file size.
    pub bytes: u64,
    /// Lowercase hex.
    pub sha256: &'static str,
    /// Pinned to a repository commit, so the file behind it cannot change.
    pub url: &'static str,
}

impl Model {
    /// The file as [`download`] and [`set`] download, check and remove it.
    pub const fn fetch_file(&self) -> File<'static> {
        File {
            name: self.file,
            bytes: self.bytes,
            sha256: self.sha256,
            url: self.url,
        }
    }
}

/// Progress is reported each time this many more bytes are on disk, and at the end.
pub const PROGRESS_STEP: u64 = 1 << 20;
const BUF_SIZE: usize = 64 << 10;

/// Why a download stopped.
#[derive(Debug)]
pub enum DownloadError {
    /// No connection, or it broke. The `.part` is kept for a resume.
    Network(String),
    /// The server answered with this status.
    Http(u16),
    /// Reading or writing the target folder failed.
    Disk(io::Error),
    /// The file has the wrong size or sha256. The `.part` is removed.
    Corrupt,
    /// The cancel flag was set. The `.part` is kept for a resume.
    Cancelled,
}

impl std::fmt::Display for DownloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Network(e) => write!(f, "network error: {e}"),
            Self::Http(status) => write!(f, "server answered {status}"),
            Self::Disk(e) => write!(f, "disk error: {e}"),
            Self::Corrupt => f.write_str("the downloaded file is damaged"),
            Self::Cancelled => f.write_str("cancelled"),
        }
    }
}

impl std::error::Error for DownloadError {}

/// Downloads `file` into `dir` (created if missing) and returns the installed file's path.
///
/// The bytes go to `<file>.part`, which a later call resumes. The file is renamed to its final
/// name only when its size is `file.bytes` and its sha256 is `file.sha256`. A file already
/// installed passes the same check before it is returned without a request; one with another
/// sha256 is removed and downloaded again, one of another size stays until the download replaces
/// it. `cancel` is checked between reads, also while an installed file or a `.part` is hashed.
/// `progress(done, total)` gets bytes on disk (while checking: bytes checked so far) and
/// `file.bytes`, never decreasing except back to 0 when an installed file fails its check or the
/// server ignores the resume and sends the whole file again.
pub fn download(
    file: &File,
    dir: &Path,
    http: &dyn Http,
    cancel: &AtomicBool,
    progress: &dyn Fn(u64, u64),
) -> Result<PathBuf, DownloadError> {
    let target = dir.join(file.name);
    if fs::metadata(&target).is_ok_and(|m| m.is_file() && m.len() == file.bytes) {
        let (hasher, _) = hash_checked(&target, file.bytes, cancel, progress)?;
        if verified(file, file.bytes, hasher) {
            return Ok(target);
        }
        fs::remove_file(&target).map_err(DownloadError::Disk)?;
    }
    fs::create_dir_all(dir).map_err(DownloadError::Disk)?;
    let part_path = part_path(dir, file.name);
    let mut done = match fs::metadata(&part_path) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
        Err(e) => return Err(DownloadError::Disk(e)),
    };
    if done > file.bytes {
        fs::remove_file(&part_path).map_err(DownloadError::Disk)?;
        done = 0;
    }
    let (mut hasher, reported) = if done > 0 {
        hash_checked(&part_path, file.bytes, cancel, progress)?
    } else {
        (Sha256::new(), None)
    };
    if cancel.load(Ordering::Relaxed) {
        return Err(DownloadError::Cancelled);
    }

    let response = http
        .get(file.url, (done > 0).then_some(done))
        .map_err(DownloadError::Network)?;
    match response.status {
        200 => {
            hasher = Sha256::new();
            done = 0;
        }
        206 if done > 0 && response.range_start == Some(done) => {}
        206 => {
            return Err(DownloadError::Network(format!(
                "asked for bytes from {done}, got {:?}",
                response.range_start
            )));
        }
        416 if done > 0 => return finish(file, &part_path, done, hasher, &target),
        status => return Err(DownloadError::Http(status)),
    }
    if response.total.is_some_and(|t| t != file.bytes) {
        return corrupt(&part_path);
    }

    let mut part = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&part_path)
        .map_err(DownloadError::Disk)?;
    part.set_len(done).map_err(DownloadError::Disk)?;
    part.seek(SeekFrom::Start(done))
        .map_err(DownloadError::Disk)?;
    if reported != Some(done) {
        progress(done, file.bytes);
    }
    let mut reported = done;
    let mut body = response.body;
    let mut buf = vec![0; BUF_SIZE];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(DownloadError::Cancelled);
        }
        let n = match body.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(DownloadError::Network(e.to_string())),
        };
        if done + n as u64 > file.bytes {
            drop(part);
            return corrupt(&part_path);
        }
        part.write_all(&buf[..n]).map_err(DownloadError::Disk)?;
        hasher.update(&buf[..n]);
        done += n as u64;
        if done - reported >= PROGRESS_STEP || done == file.bytes {
            progress(done, file.bytes);
            reported = done;
        }
    }
    drop(part);
    if done < file.bytes {
        return Err(DownloadError::Network(format!(
            "the response ended at {done} of {} bytes",
            file.bytes
        )));
    }
    finish(file, &part_path, done, hasher, &target)
}

/// Where [`download`] keeps the bytes of file `name` in `dir` until they are checked.
fn part_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.part"))
}

/// `path` is a file of exactly `bytes` bytes whose sha256 is `sha256` (lowercase hex); `false`
/// also when it cannot be read.
pub fn matches(path: &Path, bytes: u64, sha256: &str) -> bool {
    if !fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == bytes) {
        return false;
    }
    let mut hasher = Sha256::new();
    hash_file(path, &mut hasher, |_| true).is_ok() && to_hex(hasher) == sha256
}

fn to_hex(hasher: Sha256) -> String {
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Feeds the file at `path` into `hasher`, calling `go_on` with the bytes read so far after each
/// read; `Ok(false)` when `go_on` stopped it before the end.
fn hash_file(
    path: &Path,
    hasher: &mut Sha256,
    mut go_on: impl FnMut(u64) -> bool,
) -> io::Result<bool> {
    let mut file = fs::File::open(path)?;
    let mut buf = vec![0; BUF_SIZE];
    let mut read = 0;
    loop {
        match file.read(&mut buf) {
            Ok(0) => return Ok(true),
            Ok(n) => {
                hasher.update(&buf[..n]);
                read += n as u64;
                if !go_on(read) {
                    return Ok(false);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Hashes the file at `path`, reporting `progress(checked, total)` every [`PROGRESS_STEP`] and at
/// its end; returns the hasher and the last value reported. [`DownloadError::Cancelled`] when
/// `cancel` is set.
fn hash_checked(
    path: &Path,
    total: u64,
    cancel: &AtomicBool,
    progress: &dyn Fn(u64, u64),
) -> Result<(Sha256, Option<u64>), DownloadError> {
    let len = fs::metadata(path).map_err(DownloadError::Disk)?.len();
    let mut hasher = Sha256::new();
    let mut reported = None;
    let whole = hash_file(path, &mut hasher, |hashed| {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        if hashed - reported.unwrap_or(0) >= PROGRESS_STEP || hashed == len {
            progress(hashed, total);
            reported = Some(hashed);
        }
        true
    })
    .map_err(DownloadError::Disk)?;
    if !whole {
        return Err(DownloadError::Cancelled);
    }
    Ok((hasher, reported))
}

/// `done` bytes hashed into `hasher` are exactly `file`.
fn verified(file: &File, done: u64, hasher: Sha256) -> bool {
    done == file.bytes && to_hex(hasher) == file.sha256
}

/// Checks the size and the hash of the `.part`, then renames it to `target`.
fn finish(
    file: &File,
    part_path: &Path,
    done: u64,
    hasher: Sha256,
    target: &Path,
) -> Result<PathBuf, DownloadError> {
    if !verified(file, done, hasher) {
        return corrupt(part_path);
    }
    OpenOptions::new()
        .write(true)
        .open(part_path)
        .and_then(|f| f.sync_all())
        .map_err(DownloadError::Disk)?;
    fs::rename(part_path, target).map_err(DownloadError::Disk)?;
    Ok(target.to_path_buf())
}

fn corrupt(part_path: &Path) -> Result<PathBuf, DownloadError> {
    match fs::remove_file(part_path) {
        Ok(()) => Err(DownloadError::Corrupt),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(DownloadError::Corrupt),
        Err(e) => Err(DownloadError::Disk(e)),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::sync::Arc;

    use super::*;

    /// A fresh directory under the system temp dir, removed on drop.
    pub(crate) struct TempDir(pub(crate) PathBuf);

    impl TempDir {
        pub(crate) fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("toolcrab-fetch-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        pub(crate) fn file(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const LEN: usize = 3 * PROGRESS_STEP as usize + 12_345;
    const URL: &str = "https://files.test/m.bin";

    pub(crate) fn data(len: usize) -> Vec<u8> {
        let mut x: u32 = 0x9e37_79b9;
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect()
    }

    pub(crate) fn hex(bytes: &[u8]) -> &'static str {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
            .leak()
    }

    fn file_of(bytes: &[u8]) -> File<'static> {
        File {
            name: "m.bin",
            bytes: bytes.len() as u64,
            sha256: hex(bytes),
            url: URL,
        }
    }

    /// Serves `data`; every knob off is a well-behaved server that honours Range.
    struct Server {
        data: Vec<u8>,
        ignore_range: bool,
        status: Option<u16>,
        announce_total: bool,
        resume_at: Option<u64>,
        fail_at: Option<usize>,
        cancel_at: Option<(usize, Arc<AtomicBool>)>,
        calls: RefCell<Vec<Option<u64>>>,
    }

    impl Server {
        fn new(data: Vec<u8>) -> Self {
            Self {
                data,
                ignore_range: false,
                status: None,
                announce_total: true,
                resume_at: None,
                fail_at: None,
                cancel_at: None,
                calls: RefCell::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<Option<u64>> {
            self.calls.borrow().clone()
        }
    }

    /// Hands out at most 8 KiB per read, like a socket.
    pub(crate) struct Body {
        pub(crate) data: Vec<u8>,
        pub(crate) pos: usize,
        pub(crate) fail_at: Option<usize>,
        pub(crate) cancel_at: Option<(usize, Arc<AtomicBool>)>,
    }

    impl Read for Body {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.fail_at.is_some_and(|at| self.pos >= at) {
                return Err(io::ErrorKind::ConnectionReset.into());
            }
            let mut end = self
                .data
                .len()
                .min(self.pos + 8192)
                .min(self.pos + buf.len());
            if let Some(at) = self.fail_at.filter(|&at| at > self.pos) {
                end = end.min(at);
            }
            let n = end - self.pos;
            buf[..n].copy_from_slice(&self.data[self.pos..end]);
            self.pos = end;
            if let Some((at, flag)) = &self.cancel_at
                && self.pos >= *at
            {
                flag.store(true, Ordering::Relaxed);
            }
            Ok(n)
        }
    }

    impl Http for Server {
        fn get(&self, url: &str, from: Option<u64>) -> Result<Response, String> {
            assert_eq!(url, URL);
            self.calls.borrow_mut().push(from);
            let len = self.data.len() as u64;
            let total = self.announce_total.then_some(len);
            let body = |start: usize, fail_at: Option<usize>| -> Box<dyn Read> {
                Box::new(Body {
                    data: self.data[start..].to_vec(),
                    pos: 0,
                    fail_at,
                    cancel_at: self.cancel_at.clone(),
                })
            };
            if let Some(status) = self.status {
                return Ok(Response {
                    status,
                    range_start: None,
                    total: None,
                    body: Box::new(io::empty()),
                });
            }
            let (status, start) = match from {
                Some(from) if !self.ignore_range && from >= len => {
                    return Ok(Response {
                        status: 416,
                        range_start: None,
                        total,
                        body: Box::new(io::empty()),
                    });
                }
                Some(from) if !self.ignore_range => (206, self.resume_at.unwrap_or(from)),
                _ => (200, 0),
            };
            Ok(Response {
                status,
                range_start: (status == 206).then_some(start),
                total,
                body: body(start as usize, self.fail_at),
            })
        }

        fn get_text(&self, _: &str, _: Option<&str>) -> Result<TextResponse, String> {
            unreachable!("a download asks for no text")
        }
    }

    fn run(file: &File, dir: &Path, server: &dyn Http) -> Result<PathBuf, DownloadError> {
        download(file, dir, server, &AtomicBool::new(false), &|_, _| {})
    }

    fn part(dir: &TempDir) -> PathBuf {
        dir.file("m.bin.part")
    }

    fn assert_installed(dir: &TempDir, result: Result<PathBuf, DownloadError>, bytes: &[u8]) {
        assert_eq!(result.unwrap(), dir.file("m.bin"));
        assert_eq!(fs::read(dir.file("m.bin")).unwrap(), bytes);
        assert!(!part(dir).exists());
    }

    #[test]
    fn fresh_download_installs_the_file() {
        let dir = TempDir::new("dl-fresh");
        let bytes = data(LEN);
        let server = Server::new(bytes.clone());
        assert_installed(&dir, run(&file_of(&bytes), &dir.0, &server), &bytes);
        assert_eq!(server.calls(), [None]);
    }

    #[test]
    fn missing_dir_is_created() {
        let dir = TempDir::new("dl-mkdir");
        let bytes = data(1000);
        let nested = dir.file("a/b");
        let result = run(&file_of(&bytes), &nested, &Server::new(bytes.clone()));
        assert_eq!(result.unwrap(), nested.join("m.bin"));
    }

    #[test]
    fn resume_asks_for_the_rest_and_hashes_the_whole_file() {
        for have in [1, PROGRESS_STEP as usize, LEN - 1] {
            let dir = TempDir::new("dl-resume");
            let bytes = data(LEN);
            fs::write(part(&dir), &bytes[..have]).unwrap();
            let server = Server::new(bytes.clone());
            assert_installed(&dir, run(&file_of(&bytes), &dir.0, &server), &bytes);
            assert_eq!(server.calls(), [Some(have as u64)]);
        }
    }

    #[test]
    fn a_damaged_part_is_found_on_resume() {
        let dir = TempDir::new("dl-damaged-part");
        let bytes = data(LEN);
        let mut damaged = bytes[..1000].to_vec();
        damaged[10] ^= 1;
        fs::write(part(&dir), &damaged).unwrap();
        let server = Server::new(bytes.clone());
        let result = run(&file_of(&bytes), &dir.0, &server);
        assert!(matches!(result, Err(DownloadError::Corrupt)));
        assert!(!part(&dir).exists() && !dir.file("m.bin").exists());
        assert_installed(&dir, run(&file_of(&bytes), &dir.0, &server), &bytes);
        assert_eq!(server.calls(), [Some(1000), None]);
    }

    #[test]
    fn a_server_ignoring_range_restarts_from_zero() {
        let dir = TempDir::new("dl-ignore-range");
        let bytes = data(LEN);
        fs::write(part(&dir), vec![0xAA; 5000]).unwrap();
        let server = Server {
            ignore_range: true,
            ..Server::new(bytes.clone())
        };
        assert_installed(&dir, run(&file_of(&bytes), &dir.0, &server), &bytes);
        assert_eq!(server.calls(), [Some(5000)]);
    }

    #[test]
    fn a_resume_at_another_offset_is_refused_and_keeps_the_part() {
        let dir = TempDir::new("dl-wrong-offset");
        let bytes = data(LEN);
        fs::write(part(&dir), &bytes[..5000]).unwrap();
        let server = Server {
            resume_at: Some(4000),
            ..Server::new(bytes.clone())
        };
        let result = run(&file_of(&bytes), &dir.0, &server);
        assert!(matches!(result, Err(DownloadError::Network(_))));
        assert_eq!(fs::read(part(&dir)).unwrap(), &bytes[..5000]);
    }

    #[test]
    fn range_not_satisfiable_with_a_complete_part_installs_it() {
        let dir = TempDir::new("dl-416");
        let bytes = data(LEN);
        fs::write(part(&dir), &bytes).unwrap();
        let server = Server::new(bytes.clone());
        assert_installed(&dir, run(&file_of(&bytes), &dir.0, &server), &bytes);
        assert_eq!(server.calls(), [Some(LEN as u64)]);
    }

    #[test]
    fn range_not_satisfiable_with_a_damaged_complete_part_is_corrupt() {
        let dir = TempDir::new("dl-416-damaged");
        let bytes = data(LEN);
        let mut damaged = bytes.clone();
        damaged[LEN - 1] ^= 1;
        fs::write(part(&dir), &damaged).unwrap();
        let result = run(&file_of(&bytes), &dir.0, &Server::new(bytes.clone()));
        assert!(matches!(result, Err(DownloadError::Corrupt)));
        assert!(!part(&dir).exists());
    }

    #[test]
    fn a_part_longer_than_the_file_restarts_without_range() {
        let dir = TempDir::new("dl-long-part");
        let bytes = data(LEN);
        let mut long = bytes.clone();
        long.push(0);
        fs::write(part(&dir), &long).unwrap();
        let server = Server::new(bytes.clone());
        assert_installed(&dir, run(&file_of(&bytes), &dir.0, &server), &bytes);
        assert_eq!(server.calls(), [None]);
    }

    #[test]
    fn an_announced_size_other_than_the_file_is_corrupt_before_reading() {
        let dir = TempDir::new("dl-announced-size");
        let bytes = data(LEN);
        fs::write(part(&dir), &bytes[..1000]).unwrap();
        let file = File {
            bytes: LEN as u64 + 1,
            ..file_of(&bytes)
        };
        let result = run(&file, &dir.0, &Server::new(bytes.clone()));
        assert!(matches!(result, Err(DownloadError::Corrupt)));
        assert!(!part(&dir).exists() && !dir.file("m.bin").exists());
    }

    #[test]
    fn a_body_longer_than_the_file_is_corrupt() {
        let dir = TempDir::new("dl-long-body");
        let bytes = data(LEN);
        let server = Server {
            announce_total: false,
            ..Server::new(bytes.clone())
        };
        let file = file_of(&bytes[..LEN - 1]);
        let result = run(&file, &dir.0, &server);
        assert!(matches!(result, Err(DownloadError::Corrupt)));
        assert!(!part(&dir).exists() && !dir.file("m.bin").exists());
    }

    #[test]
    fn a_body_shorter_than_the_file_keeps_the_part() {
        let dir = TempDir::new("dl-short-body");
        let bytes = data(LEN);
        let server = Server {
            announce_total: false,
            ..Server::new(bytes[..LEN - 1].to_vec())
        };
        let result = run(&file_of(&bytes), &dir.0, &server);
        assert!(matches!(result, Err(DownloadError::Network(_))));
        assert_eq!(fs::read(part(&dir)).unwrap(), &bytes[..LEN - 1]);
        assert!(!dir.file("m.bin").exists());
    }

    #[test]
    fn a_wrong_hash_removes_the_part() {
        let dir = TempDir::new("dl-hash");
        let bytes = data(LEN);
        let file = File {
            sha256: hex(b"other"),
            ..file_of(&bytes)
        };
        let result = run(&file, &dir.0, &Server::new(bytes.clone()));
        assert!(matches!(result, Err(DownloadError::Corrupt)));
        assert!(!part(&dir).exists() && !dir.file("m.bin").exists());
    }

    #[test]
    fn cancel_keeps_the_part_and_a_later_call_resumes() {
        let dir = TempDir::new("dl-cancel");
        let bytes = data(LEN);
        let file = file_of(&bytes);
        let cancel = Arc::new(AtomicBool::new(false));
        let server = Server {
            cancel_at: Some((LEN / 2, cancel.clone())),
            ..Server::new(bytes.clone())
        };
        let result = download(&file, &dir.0, &server, &cancel, &|_, _| {});
        assert!(matches!(result, Err(DownloadError::Cancelled)));
        let kept = fs::read(part(&dir)).unwrap();
        assert!(kept.len() >= LEN / 2 && kept.len() < LEN);
        assert_eq!(kept, &bytes[..kept.len()]);
        assert!(!dir.file("m.bin").exists());

        let server = Server::new(bytes.clone());
        assert_installed(&dir, run(&file, &dir.0, &server), &bytes);
        assert_eq!(server.calls(), [Some(kept.len() as u64)]);
    }

    #[test]
    fn cancel_before_the_start_sends_no_request() {
        let dir = TempDir::new("dl-cancel-early");
        let bytes = data(1000);
        let server = Server::new(bytes.clone());
        let result = download(
            &file_of(&bytes),
            &dir.0,
            &server,
            &AtomicBool::new(true),
            &|_, _| {},
        );
        assert!(matches!(result, Err(DownloadError::Cancelled)));
        assert!(server.calls().is_empty());
    }

    #[test]
    fn a_network_error_mid_body_keeps_the_part_for_a_resume() {
        let dir = TempDir::new("dl-reset");
        let bytes = data(LEN);
        let file = file_of(&bytes);
        let at = 2 * PROGRESS_STEP as usize + 7;
        let server = Server {
            fail_at: Some(at),
            ..Server::new(bytes.clone())
        };
        let result = run(&file, &dir.0, &server);
        assert!(matches!(result, Err(DownloadError::Network(_))));
        assert_eq!(fs::read(part(&dir)).unwrap(), &bytes[..at]);

        let server = Server::new(bytes.clone());
        assert_installed(&dir, run(&file, &dir.0, &server), &bytes);
        assert_eq!(server.calls(), [Some(at as u64)]);
    }

    #[test]
    fn a_transport_error_before_any_byte_leaves_no_part() {
        struct Down;
        impl Http for Down {
            fn get(&self, _: &str, _: Option<u64>) -> Result<Response, String> {
                Err("connection refused".into())
            }
            fn get_text(&self, _: &str, _: Option<&str>) -> Result<TextResponse, String> {
                unreachable!()
            }
        }
        let dir = TempDir::new("dl-down");
        let bytes = data(1000);
        let result = run(&file_of(&bytes), &dir.0, &Down);
        assert!(matches!(result, Err(DownloadError::Network(e)) if e == "connection refused"));
        assert!(!part(&dir).exists());
    }

    #[test]
    fn http_errors_are_typed_and_keep_an_existing_part() {
        for status in [404, 500, 403] {
            let dir = TempDir::new("dl-status");
            let bytes = data(1000);
            let server = Server {
                status: Some(status),
                ..Server::new(bytes.clone())
            };
            let result = run(&file_of(&bytes), &dir.0, &server);
            assert!(matches!(result, Err(DownloadError::Http(s)) if s == status));
            assert!(!part(&dir).exists());

            fs::write(part(&dir), &bytes[..10]).unwrap();
            let result = run(&file_of(&bytes), &dir.0, &server);
            assert!(matches!(result, Err(DownloadError::Http(s)) if s == status));
            assert_eq!(fs::read(part(&dir)).unwrap(), &bytes[..10]);
        }
    }

    #[test]
    fn range_not_satisfiable_without_a_part_is_an_http_error() {
        let dir = TempDir::new("dl-416-fresh");
        let bytes = data(1000);
        let server = Server {
            status: Some(416),
            ..Server::new(bytes.clone())
        };
        let result = run(&file_of(&bytes), &dir.0, &server);
        assert!(matches!(result, Err(DownloadError::Http(416))));
    }

    #[test]
    fn an_installed_file_with_the_right_hash_needs_no_request() {
        for len in [0, 1, BUF_SIZE, LEN] {
            let dir = TempDir::new("dl-installed");
            let bytes = data(len);
            fs::write(dir.file("m.bin"), &bytes).unwrap();
            let server = Server::new(bytes.clone());
            assert_installed(&dir, run(&file_of(&bytes), &dir.0, &server), &bytes);
            assert!(server.calls().is_empty(), "{len}");
        }
    }

    #[test]
    fn an_installed_file_of_the_right_size_but_other_bytes_is_downloaded_again() {
        for flip in [0, 500, 999] {
            let dir = TempDir::new("dl-installed-swapped");
            let bytes = data(1000);
            let mut swapped = bytes.clone();
            swapped[flip] ^= 1;
            fs::write(dir.file("m.bin"), &swapped).unwrap();
            let server = Server::new(bytes.clone());
            assert_installed(&dir, run(&file_of(&bytes), &dir.0, &server), &bytes);
            assert_eq!(server.calls(), [None], "{flip}");
        }
    }

    #[test]
    fn a_swapped_installed_file_is_never_returned_when_the_download_fails() {
        let dir = TempDir::new("dl-installed-swapped-offline");
        let bytes = data(1000);
        fs::write(dir.file("m.bin"), vec![0; 1000]).unwrap();
        let server = Server {
            status: Some(404),
            ..Server::new(bytes.clone())
        };
        let result = run(&file_of(&bytes), &dir.0, &server);
        assert!(matches!(result, Err(DownloadError::Http(404))));
        assert!(!dir.file("m.bin").exists(), "the swapped file is removed");
    }

    #[test]
    fn an_installed_file_shows_progress_while_it_is_checked() {
        let dir = TempDir::new("dl-installed-progress");
        let bytes = data(LEN);
        fs::write(dir.file("m.bin"), &bytes).unwrap();
        let seen = RefCell::new(Vec::new());
        let result = download(
            &file_of(&bytes),
            &dir.0,
            &Server::new(bytes.clone()),
            &AtomicBool::new(false),
            &|done, total| seen.borrow_mut().push((done, total)),
        );
        assert_installed(&dir, result, &bytes);
        let (step, len) = (PROGRESS_STEP, LEN as u64);
        assert_eq!(
            seen.into_inner(),
            [(step, len), (2 * step, len), (3 * step, len), (len, len)]
        );
    }

    #[test]
    fn cancel_while_an_installed_file_is_checked_keeps_it_and_sends_no_request() {
        let dir = TempDir::new("dl-installed-cancel");
        let bytes = data(LEN);
        fs::write(dir.file("m.bin"), &bytes).unwrap();
        let server = Server::new(bytes.clone());
        let cancel = AtomicBool::new(false);
        let result = download(&file_of(&bytes), &dir.0, &server, &cancel, &|_, _| {
            cancel.store(true, Ordering::Relaxed);
        });
        assert!(matches!(result, Err(DownloadError::Cancelled)));
        assert!(server.calls().is_empty());
        assert_eq!(fs::read(dir.file("m.bin")).unwrap(), bytes);
    }

    #[test]
    fn an_installed_file_of_another_size_is_replaced() {
        let dir = TempDir::new("dl-installed-wrong");
        let bytes = data(1000);
        fs::write(dir.file("m.bin"), vec![0; 999]).unwrap();
        let server = Server::new(bytes.clone());
        assert_installed(&dir, run(&file_of(&bytes), &dir.0, &server), &bytes);
        assert_eq!(server.calls(), [None]);
    }

    #[test]
    fn progress_is_throttled_monotonic_and_ends_at_the_total() {
        let dir = TempDir::new("dl-progress");
        let bytes = data(LEN);
        let have = 100_000;
        fs::write(part(&dir), &bytes[..have]).unwrap();
        let seen = RefCell::new(Vec::new());
        let result = download(
            &file_of(&bytes),
            &dir.0,
            &Server::new(bytes.clone()),
            &AtomicBool::new(false),
            &|done, total| seen.borrow_mut().push((done, total)),
        );
        assert!(result.is_ok());
        let seen = seen.into_inner();
        assert_eq!(seen.first(), Some(&(have as u64, LEN as u64)));
        assert_eq!(seen.last(), Some(&(LEN as u64, LEN as u64)));
        assert!(seen.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(seen.iter().all(|&(_, total)| total == LEN as u64));
        assert_eq!(seen.len(), 1 + (LEN - have) / PROGRESS_STEP as usize + 1);
    }

    #[test]
    fn a_long_part_shows_progress_while_it_is_checked() {
        let dir = TempDir::new("dl-progress-hash");
        let bytes = data(LEN);
        let have = 2 * PROGRESS_STEP as usize + 5;
        fs::write(part(&dir), &bytes[..have]).unwrap();
        let seen = RefCell::new(Vec::new());
        let result = download(
            &file_of(&bytes),
            &dir.0,
            &Server::new(bytes.clone()),
            &AtomicBool::new(false),
            &|done, _| seen.borrow_mut().push(done),
        );
        assert!(result.is_ok());
        let seen = seen.into_inner();
        let (step, have) = (PROGRESS_STEP, have as u64);
        assert_eq!(
            seen[..3],
            [step, 2 * step, have],
            "checked part, then the rest"
        );
        assert!(
            seen.windows(2).all(|w| w[0] < w[1]),
            "no repeat at the resume"
        );
        assert_eq!(seen.last(), Some(&(LEN as u64)));
    }

    #[test]
    fn cancel_while_the_part_is_checked_stops_before_any_request() {
        for have in [1, BUF_SIZE, PROGRESS_STEP as usize, LEN - 1] {
            let dir = TempDir::new("dl-cancel-hash");
            let bytes = data(LEN);
            fs::write(part(&dir), &bytes[..have]).unwrap();
            let server = Server::new(bytes.clone());
            let cancel = AtomicBool::new(false);
            let checked = RefCell::new(0);
            let result = download(&file_of(&bytes), &dir.0, &server, &cancel, &|done, _| {
                *checked.borrow_mut() = done;
                cancel.store(true, Ordering::Relaxed);
            });
            assert!(matches!(result, Err(DownloadError::Cancelled)), "{have}");
            assert!(server.calls().is_empty(), "{have}");
            assert!(*checked.borrow() <= have as u64, "{have}");
            assert_eq!(fs::read(part(&dir)).unwrap(), &bytes[..have], "part kept");
        }
    }

    #[test]
    fn a_dir_that_cannot_be_written_is_a_disk_error() {
        let dir = TempDir::new("dl-disk");
        let not_a_dir = dir.file("file");
        fs::write(&not_a_dir, b"x").unwrap();
        let bytes = data(1000);
        let server = Server::new(bytes.clone());
        let result = run(&file_of(&bytes), &not_a_dir, &server);
        assert!(matches!(result, Err(DownloadError::Disk(_))));
        assert!(server.calls().is_empty());
    }

    #[test]
    fn matches_needs_the_exact_size_and_hash() {
        let dir = TempDir::new("dl-matches");
        let bytes = data(1000);
        let path = dir.file("m.bin");
        fs::write(&path, &bytes).unwrap();
        assert!(super::matches(&path, 1000, hex(&bytes)));
        assert!(!super::matches(&path, 999, hex(&bytes)), "another size");
        assert!(!super::matches(&path, 1001, hex(&bytes)), "another size");
        let mut changed = bytes.clone();
        changed[500] ^= 1;
        fs::write(&path, &changed).unwrap();
        assert!(
            !super::matches(&path, 1000, hex(&bytes)),
            "same size, other bytes"
        );
        assert!(
            !super::matches(&dir.file("gone"), 1000, hex(&bytes)),
            "missing"
        );
        assert!(!super::matches(&dir.0, 0, hex(b"")), "a folder");
        fs::write(&path, b"").unwrap();
        assert!(super::matches(&path, 0, hex(b"")), "an empty file");
    }
}
