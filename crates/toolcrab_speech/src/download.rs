//! Downloads a model with resume and checks its sha256.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::models::Model;

/// Time to open a connection, per attempt.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest wait for the next bytes of a response. There is no overall deadline.
pub const READ_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// `progress` is called each time this many more bytes are on disk, and at the end.
pub const PROGRESS_STEP: u64 = 1 << 20;
const BUF_SIZE: usize = 64 << 10;

/// Why a download stopped.
#[derive(Debug)]
pub enum DownloadError {
    /// No connection, or it broke. The `.part` is kept for a resume.
    Network(String),
    /// The server answered with this status.
    Http(u16),
    /// Reading or writing the models folder failed.
    Disk(io::Error),
    /// The file has the wrong size or sha256. The `.part` is removed.
    Corrupt,
    /// `cancel` was set. The `.part` is kept for a resume.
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

/// An HTTP GET that follows redirects.
pub trait Http {
    /// GETs `url`; with `from`, asks for the bytes from that offset on (`Range: bytes=from-`).
    /// `Err` is a transport failure; every HTTP status is an `Ok`.
    fn get(&self, url: &str, from: Option<u64>) -> Result<Response, String>;
}

/// The head of a response and its body.
pub struct Response {
    pub status: u16,
    /// The first byte of `Content-Range`.
    pub range_start: Option<u64>,
    /// The size of the whole file: the total of `Content-Range`, else `Content-Length` of a 200.
    pub total: Option<u64>,
    pub body: Box<dyn Read>,
}

/// `Http` over ureq with rustls.
pub struct UreqHttp {
    agent: ureq::Agent,
}

impl UreqHttp {
    pub fn new() -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_per_read(Some(READ_IDLE_TIMEOUT))
            .http_status_as_error(false)
            .build()
            .into();
        Self { agent }
    }
}

impl Default for UreqHttp {
    fn default() -> Self {
        Self::new()
    }
}

impl Http for UreqHttp {
    fn get(&self, url: &str, from: Option<u64>) -> Result<Response, String> {
        let mut request = self.agent.get(url);
        if let Some(from) = from {
            request = request.header("Range", format!("bytes={from}-"));
        }
        let response = request.call().map_err(|e| e.to_string())?;
        let status = response.status().as_u16();
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        let (range_start, range_total) = header("content-range")
            .map(|v| content_range(&v))
            .unwrap_or_default();
        let length = header("content-length").and_then(|v| v.trim().parse().ok());
        Ok(Response {
            status,
            range_start,
            total: range_total.or(if status == 200 { length } else { None }),
            body: Box::new(response.into_body().into_reader()),
        })
    }
}

/// The start and the total of a `Content-Range` value: `bytes 10-99/100`, `bytes */100`.
fn content_range(value: &str) -> (Option<u64>, Option<u64>) {
    let Some((range, total)) = value
        .trim()
        .strip_prefix("bytes ")
        .and_then(|v| v.split_once('/'))
    else {
        return (None, None);
    };
    let start = range.split_once('-').and_then(|(s, _)| s.parse().ok());
    (start, total.parse().ok())
}

/// Downloads `model` into `dir` (created if missing) and returns the installed file's path.
///
/// The bytes go to `<file>.part`, which a later call resumes. The file is renamed to its final
/// name only when its size is `model.bytes` and its sha256 is `model.sha256`. A file already
/// installed with the right size is returned without a request. `cancel` is checked between
/// reads. `progress(done, total)` gets bytes on disk and `model.bytes`, never decreasing.
pub fn download(
    model: &Model,
    dir: &Path,
    http: &dyn Http,
    cancel: &AtomicBool,
    progress: &dyn Fn(u64, u64),
) -> Result<PathBuf, DownloadError> {
    let target = dir.join(model.file);
    if fs::metadata(&target).is_ok_and(|m| m.is_file() && m.len() == model.bytes) {
        return Ok(target);
    }
    fs::create_dir_all(dir).map_err(DownloadError::Disk)?;
    let part_path = dir.join(format!("{}.part", model.file));
    let mut done = match fs::metadata(&part_path) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
        Err(e) => return Err(DownloadError::Disk(e)),
    };
    if done > model.bytes {
        fs::remove_file(&part_path).map_err(DownloadError::Disk)?;
        done = 0;
    }
    let mut hasher = Sha256::new();
    if done > 0 {
        hash_file(&part_path, &mut hasher).map_err(DownloadError::Disk)?;
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(DownloadError::Cancelled);
    }

    let response = http
        .get(model.url, (done > 0).then_some(done))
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
        416 if done > 0 => return finish(model, &part_path, done, hasher, &target),
        status => return Err(DownloadError::Http(status)),
    }
    if response.total.is_some_and(|t| t != model.bytes) {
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
    progress(done, model.bytes);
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
        if done + n as u64 > model.bytes {
            drop(part);
            return corrupt(&part_path);
        }
        part.write_all(&buf[..n]).map_err(DownloadError::Disk)?;
        hasher.update(&buf[..n]);
        done += n as u64;
        if done - reported >= PROGRESS_STEP || done == model.bytes {
            progress(done, model.bytes);
            reported = done;
        }
    }
    drop(part);
    if done < model.bytes {
        return Err(DownloadError::Network(format!(
            "the response ended at {done} of {} bytes",
            model.bytes
        )));
    }
    finish(model, &part_path, done, hasher, &target)
}

fn hash_file(path: &Path, hasher: &mut Sha256) -> io::Result<()> {
    let mut file = File::open(path)?;
    let mut buf = vec![0; BUF_SIZE];
    loop {
        match file.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => hasher.update(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Checks the size and the hash of the `.part`, then renames it to `target`.
fn finish(
    model: &Model,
    part_path: &Path,
    done: u64,
    hasher: Sha256,
    target: &Path,
) -> Result<PathBuf, DownloadError> {
    let hex: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if done != model.bytes || hex != model.sha256 {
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
    use crate::wav::tests::TempDir;

    const LEN: usize = 3 * PROGRESS_STEP as usize + 12_345;
    const URL: &str = "https://models.test/m.bin";

    fn data(len: usize) -> Vec<u8> {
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

    fn hex(bytes: &[u8]) -> &'static str {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
            .leak()
    }

    fn model_of(bytes: &[u8]) -> Model {
        Model {
            id: "test",
            file: "m.bin",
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
    struct Body {
        data: Vec<u8>,
        pos: usize,
        fail_at: Option<usize>,
        cancel_at: Option<(usize, Arc<AtomicBool>)>,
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
    }

    fn run(model: &Model, dir: &Path, server: &dyn Http) -> Result<PathBuf, DownloadError> {
        download(model, dir, server, &AtomicBool::new(false), &|_, _| {})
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
        assert_installed(&dir, run(&model_of(&bytes), &dir.0, &server), &bytes);
        assert_eq!(server.calls(), [None]);
    }

    #[test]
    fn missing_dir_is_created() {
        let dir = TempDir::new("dl-mkdir");
        let bytes = data(1000);
        let nested = dir.file("a/b");
        let result = run(&model_of(&bytes), &nested, &Server::new(bytes.clone()));
        assert_eq!(result.unwrap(), nested.join("m.bin"));
    }

    #[test]
    fn resume_asks_for_the_rest_and_hashes_the_whole_file() {
        for have in [1, PROGRESS_STEP as usize, LEN - 1] {
            let dir = TempDir::new("dl-resume");
            let bytes = data(LEN);
            fs::write(part(&dir), &bytes[..have]).unwrap();
            let server = Server::new(bytes.clone());
            assert_installed(&dir, run(&model_of(&bytes), &dir.0, &server), &bytes);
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
        let result = run(&model_of(&bytes), &dir.0, &server);
        assert!(matches!(result, Err(DownloadError::Corrupt)));
        assert!(!part(&dir).exists() && !dir.file("m.bin").exists());
        assert_installed(&dir, run(&model_of(&bytes), &dir.0, &server), &bytes);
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
        assert_installed(&dir, run(&model_of(&bytes), &dir.0, &server), &bytes);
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
        let result = run(&model_of(&bytes), &dir.0, &server);
        assert!(matches!(result, Err(DownloadError::Network(_))));
        assert_eq!(fs::read(part(&dir)).unwrap(), &bytes[..5000]);
    }

    #[test]
    fn range_not_satisfiable_with_a_complete_part_installs_it() {
        let dir = TempDir::new("dl-416");
        let bytes = data(LEN);
        fs::write(part(&dir), &bytes).unwrap();
        let server = Server::new(bytes.clone());
        assert_installed(&dir, run(&model_of(&bytes), &dir.0, &server), &bytes);
        assert_eq!(server.calls(), [Some(LEN as u64)]);
    }

    #[test]
    fn range_not_satisfiable_with_a_damaged_complete_part_is_corrupt() {
        let dir = TempDir::new("dl-416-damaged");
        let bytes = data(LEN);
        let mut damaged = bytes.clone();
        damaged[LEN - 1] ^= 1;
        fs::write(part(&dir), &damaged).unwrap();
        let result = run(&model_of(&bytes), &dir.0, &Server::new(bytes.clone()));
        assert!(matches!(result, Err(DownloadError::Corrupt)));
        assert!(!part(&dir).exists());
    }

    #[test]
    fn a_part_longer_than_the_model_restarts_without_range() {
        let dir = TempDir::new("dl-long-part");
        let bytes = data(LEN);
        let mut long = bytes.clone();
        long.push(0);
        fs::write(part(&dir), &long).unwrap();
        let server = Server::new(bytes.clone());
        assert_installed(&dir, run(&model_of(&bytes), &dir.0, &server), &bytes);
        assert_eq!(server.calls(), [None]);
    }

    #[test]
    fn an_announced_size_other_than_the_model_is_corrupt_before_reading() {
        let dir = TempDir::new("dl-announced-size");
        let bytes = data(LEN);
        fs::write(part(&dir), &bytes[..1000]).unwrap();
        let model = Model {
            bytes: LEN as u64 + 1,
            ..model_of(&bytes)
        };
        let result = run(&model, &dir.0, &Server::new(bytes.clone()));
        assert!(matches!(result, Err(DownloadError::Corrupt)));
        assert!(!part(&dir).exists() && !dir.file("m.bin").exists());
    }

    #[test]
    fn a_body_longer_than_the_model_is_corrupt() {
        let dir = TempDir::new("dl-long-body");
        let bytes = data(LEN);
        let server = Server {
            announce_total: false,
            ..Server::new(bytes.clone())
        };
        let model = model_of(&bytes[..LEN - 1]);
        let result = run(&model, &dir.0, &server);
        assert!(matches!(result, Err(DownloadError::Corrupt)));
        assert!(!part(&dir).exists() && !dir.file("m.bin").exists());
    }

    #[test]
    fn a_body_shorter_than_the_model_keeps_the_part() {
        let dir = TempDir::new("dl-short-body");
        let bytes = data(LEN);
        let server = Server {
            announce_total: false,
            ..Server::new(bytes[..LEN - 1].to_vec())
        };
        let result = run(&model_of(&bytes), &dir.0, &server);
        assert!(matches!(result, Err(DownloadError::Network(_))));
        assert_eq!(fs::read(part(&dir)).unwrap(), &bytes[..LEN - 1]);
        assert!(!dir.file("m.bin").exists());
    }

    #[test]
    fn a_wrong_hash_removes_the_part() {
        let dir = TempDir::new("dl-hash");
        let bytes = data(LEN);
        let model = Model {
            sha256: hex(b"other"),
            ..model_of(&bytes)
        };
        let result = run(&model, &dir.0, &Server::new(bytes.clone()));
        assert!(matches!(result, Err(DownloadError::Corrupt)));
        assert!(!part(&dir).exists() && !dir.file("m.bin").exists());
    }

    #[test]
    fn cancel_keeps_the_part_and_a_later_call_resumes() {
        let dir = TempDir::new("dl-cancel");
        let bytes = data(LEN);
        let model = model_of(&bytes);
        let cancel = Arc::new(AtomicBool::new(false));
        let server = Server {
            cancel_at: Some((LEN / 2, cancel.clone())),
            ..Server::new(bytes.clone())
        };
        let result = download(&model, &dir.0, &server, &cancel, &|_, _| {});
        assert!(matches!(result, Err(DownloadError::Cancelled)));
        let kept = fs::read(part(&dir)).unwrap();
        assert!(kept.len() >= LEN / 2 && kept.len() < LEN);
        assert_eq!(kept, &bytes[..kept.len()]);
        assert!(!dir.file("m.bin").exists());

        let server = Server::new(bytes.clone());
        assert_installed(&dir, run(&model, &dir.0, &server), &bytes);
        assert_eq!(server.calls(), [Some(kept.len() as u64)]);
    }

    #[test]
    fn cancel_before_the_start_sends_no_request() {
        let dir = TempDir::new("dl-cancel-early");
        let bytes = data(1000);
        let server = Server::new(bytes.clone());
        let result = download(
            &model_of(&bytes),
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
        let model = model_of(&bytes);
        let at = 2 * PROGRESS_STEP as usize + 7;
        let server = Server {
            fail_at: Some(at),
            ..Server::new(bytes.clone())
        };
        let result = run(&model, &dir.0, &server);
        assert!(matches!(result, Err(DownloadError::Network(_))));
        assert_eq!(fs::read(part(&dir)).unwrap(), &bytes[..at]);

        let server = Server::new(bytes.clone());
        assert_installed(&dir, run(&model, &dir.0, &server), &bytes);
        assert_eq!(server.calls(), [Some(at as u64)]);
    }

    #[test]
    fn a_transport_error_before_any_byte_leaves_no_part() {
        struct Down;
        impl Http for Down {
            fn get(&self, _: &str, _: Option<u64>) -> Result<Response, String> {
                Err("connection refused".into())
            }
        }
        let dir = TempDir::new("dl-down");
        let bytes = data(1000);
        let result = run(&model_of(&bytes), &dir.0, &Down);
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
            let result = run(&model_of(&bytes), &dir.0, &server);
            assert!(matches!(result, Err(DownloadError::Http(s)) if s == status));
            assert!(!part(&dir).exists());

            fs::write(part(&dir), &bytes[..10]).unwrap();
            let result = run(&model_of(&bytes), &dir.0, &server);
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
        let result = run(&model_of(&bytes), &dir.0, &server);
        assert!(matches!(result, Err(DownloadError::Http(416))));
    }

    #[test]
    fn an_installed_file_of_the_right_size_needs_no_request() {
        let dir = TempDir::new("dl-installed");
        let bytes = data(1000);
        fs::write(dir.file("m.bin"), vec![0; 1000]).unwrap();
        let server = Server::new(bytes.clone());
        assert_eq!(
            run(&model_of(&bytes), &dir.0, &server).unwrap(),
            dir.file("m.bin")
        );
        assert!(server.calls().is_empty());
    }

    #[test]
    fn an_installed_file_of_another_size_is_replaced() {
        let dir = TempDir::new("dl-installed-wrong");
        let bytes = data(1000);
        fs::write(dir.file("m.bin"), vec![0; 999]).unwrap();
        let server = Server::new(bytes.clone());
        assert_installed(&dir, run(&model_of(&bytes), &dir.0, &server), &bytes);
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
            &model_of(&bytes),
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
    fn a_dir_that_cannot_be_written_is_a_disk_error() {
        let dir = TempDir::new("dl-disk");
        let not_a_dir = dir.file("file");
        fs::write(&not_a_dir, b"x").unwrap();
        let bytes = data(1000);
        let server = Server::new(bytes.clone());
        let result = run(&model_of(&bytes), &not_a_dir, &server);
        assert!(matches!(result, Err(DownloadError::Disk(_))));
        assert!(server.calls().is_empty());
    }

    #[test]
    fn content_range_values() {
        assert_eq!(content_range("bytes 10-99/100"), (Some(10), Some(100)));
        assert_eq!(content_range(" bytes 0-0/1 "), (Some(0), Some(1)));
        assert_eq!(content_range("bytes */885098"), (None, Some(885_098)));
        assert_eq!(content_range("bytes 10-99/*"), (Some(10), None));
        assert_eq!(content_range("items 1-2/3"), (None, None));
        assert_eq!(content_range(""), (None, None));
    }

    #[test]
    #[ignore = "downloads the Silero model from Hugging Face"]
    fn download_vad_real() {
        use crate::models::{VAD, installed};
        let http = UreqHttp::new();
        let tail = 800_000;
        let mut response = http.get(VAD.url, Some(tail)).unwrap();
        assert_eq!(response.status, 206);
        assert_eq!(response.range_start, Some(tail));
        assert_eq!(response.total, Some(VAD.bytes));
        let mut rest = Vec::new();
        response.body.read_to_end(&mut rest).unwrap();
        assert_eq!(rest.len() as u64, VAD.bytes - tail);

        let dir = TempDir::new("dl-real");
        let seen = RefCell::new(Vec::new());
        let path = download(
            &VAD,
            &dir.0,
            &http,
            &AtomicBool::new(false),
            &|done, total| seen.borrow_mut().push((done, total)),
        )
        .unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), VAD.bytes);
        assert_eq!(installed(&dir.0), [&VAD]);
        println!(
            "installed {} ({} bytes), progress {:?}",
            path.display(),
            VAD.bytes,
            seen.borrow()
        );
    }
}
