//! A model as a set of files downloaded together (a text model is one file, a voice model and
//! its codec two): whether it is on disk, its download on a thread with progress over the whole
//! set, its cancel, the failure of the last download, and its removal.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{DownloadError, File, Http, download, part_path};

/// Puts one file into a folder: [`download`] over the network ([`HttpFetch`]), a fake in tests.
pub trait Fetch: Send + Sync {
    fn fetch(
        &self,
        file: &File,
        dir: &Path,
        cancel: &AtomicBool,
        progress: &dyn Fn(u64, u64),
    ) -> Result<PathBuf, DownloadError>;
}

/// [`download`] over an [`Http`].
pub struct HttpFetch<H>(pub H);

impl<H: Http + Send + Sync> Fetch for HttpFetch<H> {
    fn fetch(
        &self,
        file: &File,
        dir: &Path,
        cancel: &AtomicBool,
        progress: &dyn Fn(u64, u64),
    ) -> Result<PathBuf, DownloadError> {
        download(file, dir, &self.0, cancel, progress)
    }
}

/// Whether every file of `files` is in `dir` with exactly its size; `true` for no files. The
/// sha256 is not read here (it is checked when a file is downloaded or resumed), so the check
/// stays cheap enough to repeat on every progress report.
pub fn present(dir: &Path, files: &[File]) -> bool {
    files.iter().all(|file| {
        fs::metadata(dir.join(file.name)).is_ok_and(|m| m.is_file() && m.len() == file.bytes)
    })
}

/// Fetches `files` into `dir` one after another; `progress(done, total)` counts the bytes of the
/// whole set, the files before the current one included. Stops at the first error: the files
/// already installed stay, and the current one's `.part` is kept or removed as [`download`] does,
/// so the next call resumes where this one stopped.
pub fn download_set(
    fetch: &dyn Fetch,
    files: &[File],
    dir: &Path,
    cancel: &AtomicBool,
    progress: &dyn Fn(u64, u64),
) -> Result<(), DownloadError> {
    let total = files.iter().map(|file| file.bytes).sum();
    let mut before = 0;
    for file in files {
        fetch.fetch(file, dir, cancel, &|done, _| progress(before + done, total))?;
        before += file.bytes;
    }
    Ok(())
}

/// Removes every file of `files` and its `.part` from `dir`, in order, each file before its
/// `.part`; `false` when no file of the set was installed (a lone `.part` is removed all the
/// same). The first removal that fails stops it: the error names that path, and what was
/// removed before it stays removed.
pub fn remove(dir: &Path, files: &[File]) -> io::Result<bool> {
    let mut removed = false;
    for file in files {
        for (path, installed) in [
            (dir.join(file.name), true),
            (part_path(dir, file.name), false),
        ] {
            match fs::remove_file(&path) {
                Ok(()) => removed |= installed,
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(io::Error::new(
                        error.kind(),
                        format!("{}: {error}", path.display()),
                    ));
                }
            }
        }
    }
    Ok(removed)
}

/// A model's files, as far as their owner knows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ModelState {
    #[default]
    Missing,
    /// Bytes of the whole set together; none done while it waits for another model's download
    /// to stop.
    Downloading {
        done: u64,
        total: u64,
    },
    Ready,
    /// The last download failed; a new one may be started.
    Failed(DownloadFailure),
}

/// Why the last download failed: the cause a window translates, and the error as written
/// (English, for the CLI, MCP and as a window's detail). Shows as `detail`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadFailure {
    pub cause: FailureCause,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureCause {
    /// No connection, or it broke.
    Network,
    /// The server answered with this HTTP status.
    Server(u16),
    /// The models folder's disk has no room left.
    DiskFull,
    /// Reading or writing the models folder failed otherwise.
    Disk,
    /// The file had the wrong size or sha256 and was removed.
    Corrupt,
    /// Anything else, such as the download thread not starting.
    Unexpected,
}

impl FailureCause {
    /// The cause of `error`, met in the models folder: [`Self::DiskFull`] or [`Self::Disk`].
    pub fn of_disk(error: &io::Error) -> Self {
        match error.kind() {
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => Self::DiskFull,
            _ => Self::Disk,
        }
    }
}

impl DownloadFailure {
    /// The failure `error` is; `None` for a cancel, which is no failure.
    pub fn of(error: &DownloadError) -> Option<Self> {
        let cause = match error {
            DownloadError::Network(_) => FailureCause::Network,
            DownloadError::Http(status) => FailureCause::Server(*status),
            DownloadError::Disk(e) => FailureCause::of_disk(e),
            DownloadError::Corrupt => FailureCause::Corrupt,
            DownloadError::Cancelled => return None,
        };
        Some(Self {
            cause,
            detail: error.to_string(),
        })
    }
}

impl std::fmt::Display for DownloadFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.detail)
    }
}

/// What a download's thread tells its owner, who hands it back to [`Downloads::progress`] and
/// [`Downloads::finished`] on its own thread.
#[derive(Debug)]
pub enum Report {
    Progress { done: u64, total: u64 },
    Finished(Result<(), DownloadError>),
}

struct Download {
    id: &'static str,
    cancel: Arc<AtomicBool>,
    /// The model to download once the thread reports, after a cancel it may already have taken,
    /// and the bytes of its set.
    again: Option<(&'static str, u64)>,
    done: u64,
    total: u64,
}

/// The download of one model's set of files at a time, on its own thread, and the failure of
/// the last one.
#[derive(Default)]
pub struct Downloads {
    current: Option<Download>,
    failure: Option<(&'static str, DownloadFailure)>,
}

impl Downloads {
    /// The model whose download runs, also while it stops.
    pub fn running(&self) -> Option<&'static str> {
        self.current.as_ref().map(|d| d.id)
    }

    /// Whether model `id` is the [`Self::running`] one or the one that follows it.
    pub fn holds(&self, id: &str) -> bool {
        self.current
            .as_ref()
            .is_some_and(|d| d.id == id || d.again.is_some_and(|(next, _)| next == id))
    }

    /// Downloads `files` of model `id` into `dir` ([`download_set`]), sending each [`Report`] to
    /// `report`. While another model downloads, that one stops and `id` follows,
    /// [`ModelState::Downloading`] from now on; while `id` itself stops, it goes on.
    pub fn start(
        &mut self,
        id: &'static str,
        files: Vec<File<'static>>,
        dir: PathBuf,
        fetch: Arc<dyn Fetch>,
        report: impl Fn(Report) + Send + 'static,
    ) {
        let total: u64 = files.iter().map(|file| file.bytes).sum();
        if let Some(download) = &mut self.current {
            if download.id != id {
                download.cancel.store(true, Ordering::Relaxed);
                download.again = Some((id, total));
            } else if download.cancel.swap(false, Ordering::Relaxed) {
                download.again = Some((id, total));
            }
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let thread_cancel = cancel.clone();
        let spawned = std::thread::Builder::new()
            .name("toolcrab-model-download".into())
            .spawn(move || {
                let progress = |done, total| report(Report::Progress { done, total });
                let result = download_set(&*fetch, &files, &dir, &thread_cancel, &progress);
                report(Report::Finished(result));
            });
        self.failure = match spawned {
            Err(error) => {
                log::error!("model {id}: cannot start the download: {error}");
                Some((
                    id,
                    DownloadFailure {
                        cause: FailureCause::Unexpected,
                        detail: format!("cannot start the download: {error}"),
                    },
                ))
            }
            Ok(_) => {
                log::info!("model {id}: download started, {total} bytes");
                self.current = Some(Download {
                    id,
                    cancel,
                    again: None,
                    done: 0,
                    total,
                });
                None
            }
        };
    }

    /// Stops the download and drops the one that was to follow; the part kept on disk lets the
    /// next one resume. However the thread ends after this, it is no failure.
    pub fn cancel(&mut self) {
        if let Some(download) = &mut self.current {
            download.cancel.store(true, Ordering::Relaxed);
            download.again = None;
        }
    }

    /// Forgets the last failure.
    pub fn clear_failure(&mut self) {
        self.failure = None;
    }

    /// A [`Report::Progress`] of the running download; ignored once it stops.
    pub fn progress(&mut self, done: u64, total: u64) {
        if let Some(download) = &mut self.current
            && !download.cancel.load(Ordering::Relaxed)
        {
            download.done = done;
            download.total = total;
        }
    }

    /// The [`Report::Finished`] of the download's thread; the model to download next, if any.
    ///
    /// Decision record: `docs/adr/0088-model-choice-and-deletion.md`.
    pub fn finished(&mut self, result: Result<(), DownloadError>) -> Option<&'static str> {
        let ended = self.current.take()?;
        let stopped = ended.cancel.load(Ordering::Relaxed) || ended.again.is_some();
        self.failure = None;
        match &result {
            Ok(()) => log::info!("model {}: downloaded, {} bytes", ended.id, ended.total),
            Err(error) if stopped => log::info!("model {}: download stopped: {error}", ended.id),
            Err(error) => {
                log::warn!("model {}: download failed: {error}", ended.id);
                self.failure = DownloadFailure::of(error).map(|why| (ended.id, why));
            }
        }
        ended.again.map(|(id, _)| id)
    }

    /// The state of model `id`, `ready` when its files are there.
    pub fn state(&self, id: &str, ready: bool) -> ModelState {
        match &self.current {
            _ if ready => ModelState::Ready,
            Some(d) if d.id == id && !d.cancel.load(Ordering::Relaxed) => ModelState::Downloading {
                done: d.done,
                total: d.total,
            },
            Some(Download {
                again: Some((next, total)),
                ..
            }) if *next == id => ModelState::Downloading {
                done: 0,
                total: *total,
            },
            _ => match &self.failure {
                Some((failed, why)) if *failed == id => ModelState::Failed(why.clone()),
                _ => ModelState::Missing,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::Read;
    use std::sync::Mutex;
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;
    use crate::tests::{Body, TempDir, data, hex};
    use crate::{PROGRESS_STEP, Response, TextResponse};

    const STEP: u64 = PROGRESS_STEP;
    /// Not a multiple of `STEP`, so each file ends between two steps.
    const A_LEN: usize = STEP as usize + 10;
    const B_LEN: usize = 2 * STEP as usize + 5;
    const A_URL: &str = "https://files.test/voice.gguf";
    const B_URL: &str = "https://files.test/codec.gguf";

    struct Set {
        a: Vec<u8>,
        b: Vec<u8>,
    }

    impl Set {
        fn new() -> Self {
            let both = data(A_LEN + B_LEN);
            Self {
                a: both[..A_LEN].to_vec(),
                b: both[A_LEN..].to_vec(),
            }
        }

        fn a(&self) -> File<'static> {
            File {
                name: "voice.gguf",
                bytes: A_LEN as u64,
                sha256: hex(&self.a),
                url: A_URL,
            }
        }

        fn b(&self) -> File<'static> {
            File {
                name: "codec.gguf",
                bytes: B_LEN as u64,
                sha256: hex(&self.b),
                url: B_URL,
            }
        }

        fn files(&self) -> [File<'static>; 2] {
            [self.a(), self.b()]
        }

        fn server(&self) -> Server {
            Server {
                files: HashMap::from([(A_URL, self.a.clone()), (B_URL, self.b.clone())]),
                status: None,
                fail: None,
                cancel: None,
                calls: Mutex::new(Vec::new()),
            }
        }
    }

    /// Serves files by URL and honours Range; `fail` breaks and `cancel` sets its flag once that
    /// URL's body passes the offset.
    struct Server {
        files: HashMap<&'static str, Vec<u8>>,
        status: Option<(&'static str, u16)>,
        fail: Option<(&'static str, usize)>,
        cancel: Option<(&'static str, usize, Arc<AtomicBool>)>,
        calls: Mutex<Vec<(String, Option<u64>)>>,
    }

    impl Server {
        fn calls(&self) -> Vec<(String, Option<u64>)> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Http for Server {
        fn get(&self, url: &str, from: Option<u64>) -> Result<Response, String> {
            self.calls.lock().unwrap().push((url.into(), from));
            if let Some((_, status)) = self.status.filter(|(u, _)| *u == url) {
                return Ok(Response {
                    status,
                    range_start: None,
                    total: None,
                    body: Box::new(io::empty()),
                });
            }
            let bytes = &self.files[url];
            let start = from.unwrap_or(0) as usize;
            let at = |offset: usize| offset.saturating_sub(start);
            Ok(Response {
                status: if from.is_some() { 206 } else { 200 },
                range_start: from,
                total: Some(bytes.len() as u64),
                body: Box::new(Body {
                    data: bytes[start..].to_vec(),
                    pos: 0,
                    fail_at: self.fail.filter(|(u, _)| *u == url).map(|(_, o)| at(o)),
                    cancel_at: self
                        .cancel
                        .clone()
                        .filter(|(u, ..)| *u == url)
                        .map(|(_, o, flag)| (at(o), flag)),
                }),
            })
        }

        fn get_text(&self, _: &str, _: Option<&str>) -> Result<TextResponse, String> {
            unreachable!("a download asks for no text")
        }
    }

    fn calls(list: &[(&str, Option<u64>)]) -> Vec<(String, Option<u64>)> {
        list.iter().map(|&(u, f)| (u.to_string(), f)).collect()
    }

    fn run(server: Server, files: &[File], dir: &Path) -> (Result<(), DownloadError>, Server) {
        let fetch = HttpFetch(server);
        let cancel = fetch
            .0
            .cancel
            .as_ref()
            .map_or_else(|| Arc::new(AtomicBool::new(false)), |(_, _, f)| f.clone());
        let result = download_set(&fetch, files, dir, &cancel, &|_, _| {});
        (result, fetch.0)
    }

    fn read(dir: &TempDir, name: &str) -> Vec<u8> {
        fs::read(dir.file(name)).unwrap()
    }

    #[test]
    fn present_needs_every_file_of_the_set_with_its_size() {
        let dir = TempDir::new("set-present");
        let set = Set::new();
        let [a, b] = set.files();
        assert!(present(&dir.0, &[]), "no files");
        assert!(!present(&dir.0, &[a]), "one of one missing");
        fs::write(dir.file(a.name), &set.a).unwrap();
        assert!(present(&dir.0, &[a]), "one of one");
        assert!(!present(&dir.0, &[a, b]), "the second missing");
        assert!(!present(&dir.0, &[b, a]), "the first missing");
        fs::write(dir.file(b.name), &set.b[..B_LEN - 1]).unwrap();
        assert!(!present(&dir.0, &[a, b]), "the second one byte short");
        fs::write(dir.file(b.name), [&set.b[..], &[0]].concat()).unwrap();
        assert!(!present(&dir.0, &[a, b]), "the second one byte long");
        fs::write(dir.file(b.name), &set.b).unwrap();
        assert!(present(&dir.0, &[a, b]), "both");
        fs::remove_file(dir.file(a.name)).unwrap();
        fs::create_dir(dir.file(a.name)).unwrap();
        assert!(!present(&dir.0, &[a, b]), "a folder of the file's name");
        assert!(!present(&dir.file("gone"), &[b]), "no folder");
    }

    #[test]
    fn a_set_of_one_downloads_like_its_file() {
        let dir = TempDir::new("set-one");
        let set = Set::new();
        let seen = Mutex::new(Vec::new());
        let fetch = HttpFetch(set.server());
        let result = download_set(
            &fetch,
            &[set.a()],
            &dir.0,
            &AtomicBool::new(false),
            &|done, total| seen.lock().unwrap().push((done, total)),
        );
        assert!(result.is_ok());
        let len = A_LEN as u64;
        assert_eq!(
            seen.into_inner().unwrap(),
            [(0, len), (STEP, len), (len, len)]
        );
        assert_eq!(read(&dir, "voice.gguf"), set.a);
        assert_eq!(fetch.0.calls(), calls(&[(A_URL, None)]));
    }

    #[test]
    fn progress_runs_over_the_bytes_of_the_whole_set() {
        let dir = TempDir::new("set-progress");
        let set = Set::new();
        let seen = Mutex::new(Vec::new());
        let fetch = HttpFetch(set.server());
        let result = download_set(
            &fetch,
            &set.files(),
            &dir.0,
            &AtomicBool::new(false),
            &|done, total| seen.lock().unwrap().push((done, total)),
        );
        assert!(result.is_ok());
        let (a, t) = (A_LEN as u64, (A_LEN + B_LEN) as u64);
        assert_eq!(
            seen.into_inner().unwrap(),
            [
                (0, t),
                (STEP, t),
                (a, t),
                (a, t),
                (a + STEP, t),
                (a + 2 * STEP, t),
                (t, t),
            ],
            "0, the first file, the second from where the first ended, the end"
        );
        assert_eq!(read(&dir, "voice.gguf"), set.a);
        assert_eq!(read(&dir, "codec.gguf"), set.b);
        assert_eq!(fetch.0.calls(), calls(&[(A_URL, None), (B_URL, None)]));
    }

    #[test]
    fn no_files_is_done_without_a_request() {
        let dir = TempDir::new("set-empty");
        let (result, server) = run(Set::new().server(), &[], &dir.0);
        assert!(result.is_ok());
        assert!(server.calls().is_empty());
    }

    #[test]
    fn an_installed_set_needs_no_request() {
        let dir = TempDir::new("set-installed");
        let set = Set::new();
        fs::write(dir.file("voice.gguf"), &set.a).unwrap();
        fs::write(dir.file("codec.gguf"), &set.b).unwrap();
        let (result, server) = run(set.server(), &set.files(), &dir.0);
        assert!(result.is_ok());
        assert!(server.calls().is_empty());
    }

    #[test]
    fn an_installed_first_file_of_other_bytes_is_downloaded_again() {
        let dir = TempDir::new("set-swapped");
        let set = Set::new();
        let mut swapped = set.a.clone();
        swapped[A_LEN / 2] ^= 1;
        fs::write(dir.file("voice.gguf"), &swapped).unwrap();
        fs::write(dir.file("codec.gguf"), &set.b).unwrap();
        assert!(present(&dir.0, &set.files()), "the size alone matches");
        let (result, server) = run(set.server(), &set.files(), &dir.0);
        assert!(result.is_ok());
        assert_eq!(read(&dir, "voice.gguf"), set.a);
        assert_eq!(server.calls(), calls(&[(A_URL, None)]));
    }

    #[test]
    fn a_wrong_checksum_of_the_second_file_keeps_the_first() {
        let dir = TempDir::new("set-corrupt-b");
        let set = Set::new();
        let files = [
            set.a(),
            File {
                sha256: hex(b"other"),
                ..set.b()
            },
        ];
        let (result, server) = run(set.server(), &files, &dir.0);
        assert!(matches!(result, Err(DownloadError::Corrupt)));
        assert_eq!(read(&dir, "voice.gguf"), set.a);
        assert!(!dir.file("codec.gguf").exists() && !dir.file("codec.gguf.part").exists());
        assert!(!present(&dir.0, &files));
        assert_eq!(server.calls(), calls(&[(A_URL, None), (B_URL, None)]));
    }

    #[test]
    fn a_wrong_size_of_the_first_file_stops_before_the_second() {
        let dir = TempDir::new("set-size-a");
        let set = Set::new();
        let files = [
            File {
                bytes: A_LEN as u64 - 1,
                ..set.a()
            },
            set.b(),
        ];
        let (result, server) = run(set.server(), &files, &dir.0);
        assert!(matches!(result, Err(DownloadError::Corrupt)));
        assert!(!dir.file("voice.gguf").exists() && !dir.file("voice.gguf.part").exists());
        assert_eq!(server.calls(), calls(&[(A_URL, None)]), "no second request");
    }

    #[test]
    fn cancel_in_the_first_file_keeps_its_part_and_a_later_call_resumes() {
        let dir = TempDir::new("set-cancel-a");
        let set = Set::new();
        let flag = Arc::new(AtomicBool::new(false));
        let server = Server {
            cancel: Some((A_URL, A_LEN / 2, flag)),
            ..set.server()
        };
        let (result, server) = run(server, &set.files(), &dir.0);
        assert!(matches!(result, Err(DownloadError::Cancelled)));
        assert_eq!(
            server.calls(),
            calls(&[(A_URL, None)]),
            "the second not asked"
        );
        let kept = read(&dir, "voice.gguf.part");
        assert!(
            kept.len() >= A_LEN / 2 && kept.len() < A_LEN,
            "{}",
            kept.len()
        );
        assert_eq!(kept, &set.a[..kept.len()]);
        assert!(!dir.file("voice.gguf").exists() && !dir.file("codec.gguf.part").exists());

        let (result, server) = run(set.server(), &set.files(), &dir.0);
        assert!(result.is_ok());
        assert_eq!(
            server.calls(),
            calls(&[(A_URL, Some(kept.len() as u64)), (B_URL, None)])
        );
        assert_eq!(read(&dir, "voice.gguf"), set.a);
        assert_eq!(read(&dir, "codec.gguf"), set.b);
    }

    #[test]
    fn cancel_in_the_second_file_keeps_the_first_and_the_part() {
        let dir = TempDir::new("set-cancel-b");
        let set = Set::new();
        let flag = Arc::new(AtomicBool::new(false));
        let server = Server {
            cancel: Some((B_URL, STEP as usize, flag)),
            ..set.server()
        };
        let (result, _) = run(server, &set.files(), &dir.0);
        assert!(matches!(result, Err(DownloadError::Cancelled)));
        assert_eq!(read(&dir, "voice.gguf"), set.a, "the first stays installed");
        let kept = read(&dir, "codec.gguf.part");
        assert!(kept.len() >= STEP as usize && kept.len() < B_LEN);
        assert_eq!(kept, &set.b[..kept.len()]);

        let (result, server) = run(set.server(), &set.files(), &dir.0);
        assert!(result.is_ok());
        assert_eq!(
            server.calls(),
            calls(&[(B_URL, Some(kept.len() as u64))]),
            "the first is checked on disk, the second resumed"
        );
        assert_eq!(read(&dir, "codec.gguf"), set.b);
    }

    #[test]
    fn a_network_failure_in_the_second_file_keeps_both_for_a_resume() {
        let dir = TempDir::new("set-fail-b");
        let set = Set::new();
        let at = STEP as usize + 7;
        let server = Server {
            fail: Some((B_URL, at)),
            ..set.server()
        };
        let (result, _) = run(server, &set.files(), &dir.0);
        assert!(matches!(result, Err(DownloadError::Network(_))));
        assert_eq!(read(&dir, "voice.gguf"), set.a);
        assert_eq!(read(&dir, "codec.gguf.part"), &set.b[..at]);

        let (result, server) = run(set.server(), &set.files(), &dir.0);
        assert!(result.is_ok());
        assert_eq!(server.calls(), calls(&[(B_URL, Some(at as u64))]));
        assert_eq!(read(&dir, "codec.gguf"), set.b);
    }

    #[test]
    fn a_server_error_on_the_second_file_keeps_the_first() {
        let dir = TempDir::new("set-404-b");
        let set = Set::new();
        let server = Server {
            status: Some((B_URL, 404)),
            ..set.server()
        };
        let (result, _) = run(server, &set.files(), &dir.0);
        assert!(matches!(result, Err(DownloadError::Http(404))));
        assert_eq!(read(&dir, "voice.gguf"), set.a);
        assert!(!dir.file("codec.gguf").exists() && !dir.file("codec.gguf.part").exists());
    }

    #[test]
    fn remove_takes_every_file_of_the_set_and_its_parts() {
        let dir = TempDir::new("set-remove");
        let set = Set::new();
        let files = set.files();
        fs::write(dir.file("voice.gguf"), &set.a).unwrap();
        fs::write(dir.file("codec.gguf.part"), &set.b[..10]).unwrap();
        fs::write(dir.file("other.gguf"), b"x").unwrap();
        assert!(remove(&dir.0, &files).unwrap(), "one installed, one part");
        for name in ["voice.gguf", "codec.gguf.part"] {
            assert!(!dir.file(name).exists(), "{name}");
        }
        assert!(dir.file("other.gguf").exists(), "only the set's files");
        assert!(!remove(&dir.0, &files).unwrap(), "gone");

        fs::write(dir.file("voice.gguf.part"), b"x").unwrap();
        assert!(
            !remove(&dir.0, &files).unwrap(),
            "a lone part is no installed file"
        );
        assert!(!dir.file("voice.gguf.part").exists(), "but it is removed");

        fs::write(dir.file("voice.gguf"), &set.a).unwrap();
        fs::write(dir.file("codec.gguf"), &set.b).unwrap();
        assert!(remove(&dir.0, &files[1..]).unwrap(), "a set of one");
        assert!(dir.file("voice.gguf").exists() && !dir.file("codec.gguf").exists());
        assert!(!remove(&dir.file("gone"), &files).unwrap(), "no folder");
    }

    #[test]
    fn a_file_that_cannot_be_removed_is_an_error_naming_it() {
        let dir = TempDir::new("set-remove-error");
        let set = Set::new();
        fs::create_dir(dir.file("voice.gguf")).unwrap();
        let error = remove(&dir.0, &set.files()).unwrap_err();
        let path = dir.file("voice.gguf").display().to_string();
        assert!(
            error.to_string().starts_with(&format!("{path}: ")),
            "{error}"
        );
    }

    /// Holds each fetch until `release` is set or the download is cancelled; then fails with
    /// `fail` or installs nothing and reports the file's end.
    #[derive(Default)]
    struct Gate {
        release: AtomicBool,
        fail: Mutex<Option<DownloadError>>,
        fetched: Mutex<Vec<String>>,
    }

    impl Fetch for Arc<Gate> {
        fn fetch(
            &self,
            file: &File,
            _: &Path,
            cancel: &AtomicBool,
            progress: &dyn Fn(u64, u64),
        ) -> Result<PathBuf, DownloadError> {
            self.fetched.lock().unwrap().push(file.url.to_owned());
            progress(0, file.bytes);
            while !self.release.load(Ordering::SeqCst) {
                if cancel.load(Ordering::Relaxed) {
                    return Err(DownloadError::Cancelled);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            if let Some(error) = self.fail.lock().unwrap().take() {
                return Err(error);
            }
            progress(file.bytes, file.bytes);
            Ok(PathBuf::from(file.name))
        }
    }

    struct Rig {
        gate: Arc<Gate>,
        downloads: Downloads,
        tx: mpsc::Sender<Report>,
        rx: mpsc::Receiver<Report>,
        files: Vec<File<'static>>,
    }

    impl Rig {
        fn new() -> Self {
            let (tx, rx) = mpsc::channel();
            Self {
                gate: Arc::default(),
                downloads: Downloads::default(),
                tx,
                rx,
                files: Set::new().files().to_vec(),
            }
        }

        fn start(&mut self, id: &'static str) {
            let tx = self.tx.clone();
            self.downloads.start(
                id,
                self.files.clone(),
                PathBuf::new(),
                Arc::new(self.gate.clone()),
                move |report| tx.send(report).unwrap(),
            );
        }

        /// Hands reports to `downloads` until the thread finishes; what `finished` returned.
        fn until_finished(&mut self) -> Option<&'static str> {
            loop {
                match self.rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                    Report::Progress { done, total } => self.downloads.progress(done, total),
                    Report::Finished(result) => return self.downloads.finished(result),
                }
            }
        }

        /// Hands `result` to `downloads` as the thread's end, once the thread has ended.
        fn end_as(&mut self, result: Result<(), DownloadError>) -> Option<&'static str> {
            while !matches!(
                self.rx.recv_timeout(Duration::from_secs(10)).unwrap(),
                Report::Finished(_)
            ) {}
            self.downloads.finished(result)
        }
    }

    const TOTAL: u64 = (A_LEN + B_LEN) as u64;

    #[test]
    fn a_download_runs_reports_and_ends_ready() {
        let mut rig = Rig::new();
        assert_eq!(rig.downloads.running(), None);
        assert_eq!(rig.downloads.state("m", false), ModelState::Missing);
        rig.start("m");
        assert_eq!(rig.downloads.running(), Some("m"));
        assert_eq!(
            rig.downloads.state("m", false),
            ModelState::Downloading {
                done: 0,
                total: TOTAL
            }
        );
        assert_eq!(rig.downloads.state("other", false), ModelState::Missing);
        rig.downloads.progress(A_LEN as u64, TOTAL);
        assert_eq!(
            rig.downloads.state("m", false),
            ModelState::Downloading {
                done: A_LEN as u64,
                total: TOTAL
            }
        );
        assert_eq!(rig.downloads.state("m", true), ModelState::Ready);
        rig.gate.release.store(true, Ordering::SeqCst);
        assert_eq!(rig.until_finished(), None);
        assert_eq!(rig.downloads.running(), None);
        assert_eq!(*rig.gate.fetched.lock().unwrap(), [A_URL, B_URL]);
        assert_eq!(rig.downloads.state("m", true), ModelState::Ready);
    }

    #[test]
    fn a_failed_download_is_the_model_s_failure_until_cleared() {
        let mut rig = Rig::new();
        *rig.gate.fail.lock().unwrap() = Some(DownloadError::Http(404));
        rig.gate.release.store(true, Ordering::SeqCst);
        rig.start("m");
        assert_eq!(rig.until_finished(), None);
        let failed = ModelState::Failed(DownloadFailure {
            cause: FailureCause::Server(404),
            detail: "server answered 404".into(),
        });
        assert_eq!(rig.downloads.state("m", false), failed);
        assert_eq!(rig.downloads.state("other", false), ModelState::Missing);
        assert_eq!(rig.downloads.state("m", true), ModelState::Ready);
        rig.downloads.clear_failure();
        assert_eq!(rig.downloads.state("m", false), ModelState::Missing);
    }

    #[test]
    fn a_cancel_is_no_failure_and_freezes_the_progress() {
        let mut rig = Rig::new();
        rig.start("m");
        rig.downloads.cancel();
        assert_eq!(rig.downloads.running(), Some("m"), "while it stops");
        assert_eq!(rig.downloads.state("m", false), ModelState::Missing);
        rig.downloads.progress(5, TOTAL);
        assert_eq!(rig.until_finished(), None);
        assert_eq!(rig.downloads.state("m", false), ModelState::Missing);
        assert_eq!(rig.downloads.running(), None);
        assert_eq!(
            *rig.gate.fetched.lock().unwrap(),
            [A_URL],
            "stopped in file 1"
        );
    }

    #[test]
    fn another_model_stops_the_running_one_and_follows_it() {
        let mut rig = Rig::new();
        rig.start("m");
        rig.files.truncate(1);
        assert!(rig.downloads.holds("m") && !rig.downloads.holds("n"));
        rig.start("n");
        assert_eq!(rig.downloads.running(), Some("m"), "one at a time");
        assert!(rig.downloads.holds("m") && rig.downloads.holds("n"));
        assert!(!rig.downloads.holds("other"));
        assert_eq!(rig.downloads.state("m", false), ModelState::Missing);
        let waiting = ModelState::Downloading {
            done: 0,
            total: A_LEN as u64,
        };
        assert_eq!(rig.downloads.state("n", false), waiting);
        assert_eq!(rig.downloads.state("n", true), ModelState::Ready);
        assert_eq!(rig.downloads.state("other", false), ModelState::Missing);
        rig.downloads.progress(5, TOTAL);
        assert_eq!(
            rig.downloads.state("n", false),
            waiting,
            "the progress of \"m\" is not its own"
        );
        assert_eq!(rig.until_finished(), Some("n"));
        assert!(!rig.downloads.holds("m"));
        rig.start("n");
        assert_eq!(rig.downloads.running(), Some("n"));
        assert_eq!(rig.downloads.state("n", false), waiting, "started");
        rig.gate.release.store(true, Ordering::SeqCst);
        assert_eq!(rig.until_finished(), None);
        assert_eq!(rig.downloads.state("m", false), ModelState::Missing);
    }

    #[test]
    fn only_the_last_model_asked_for_waits() {
        let mut rig = Rig::new();
        let coming = ModelState::Downloading {
            done: 0,
            total: TOTAL,
        };
        let shown = |rig: &Rig| ["m", "n", "o"].map(|id| rig.downloads.state(id, false));
        rig.start("m");
        rig.start("n");
        rig.start("o");
        assert_eq!(
            shown(&rig),
            [ModelState::Missing, ModelState::Missing, coming.clone()]
        );
        rig.start("m");
        assert_eq!(
            shown(&rig),
            [coming, ModelState::Missing, ModelState::Missing],
            "back to the running one"
        );
        rig.gate.release.store(true, Ordering::SeqCst);
        assert_eq!(rig.until_finished(), Some("m"));
    }

    #[test]
    fn a_cancel_drops_the_model_that_was_to_follow() {
        let mut rig = Rig::new();
        rig.start("m");
        rig.start("n");
        rig.downloads.cancel();
        assert_eq!(rig.downloads.state("n", false), ModelState::Missing);
        assert!(!rig.downloads.holds("n"));
        assert_eq!(rig.until_finished(), None);
        assert_eq!(rig.downloads.state("n", false), ModelState::Missing);
        assert_eq!(rig.downloads.running(), None);
        assert_eq!(
            *rig.gate.fetched.lock().unwrap(),
            [A_URL],
            "only \"m\" was asked for"
        );
    }

    /// Where a `Stalling` server hangs.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Hang {
        Connect,
        Read,
    }

    /// Hangs once, deaf to a cancel: tells `reached`, waits for `free`, then breaks or goes on.
    struct Stalling {
        hang: Hang,
        breaks: bool,
        data: Vec<u8>,
        reached: mpsc::Sender<()>,
        free: Mutex<Option<mpsc::Receiver<()>>>,
    }

    struct StallingBody {
        data: io::Cursor<Vec<u8>>,
        breaks: bool,
        reached: mpsc::Sender<()>,
        free: Option<mpsc::Receiver<()>>,
    }

    /// The bytes a `Hang::Read` serves before it hangs.
    const BEFORE: usize = 100;

    impl Read for StallingBody {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.free.is_some() && self.data.position() == 0 {
                return self.data.read(&mut buf[..BEFORE]);
            }
            if let Some(free) = self.free.take() {
                self.reached.send(()).unwrap();
                free.recv().unwrap();
                if self.breaks {
                    return Err(ErrorKind::TimedOut.into());
                }
            }
            self.data.read(buf)
        }
    }

    impl Http for Stalling {
        fn get(&self, _: &str, _: Option<u64>) -> Result<Response, String> {
            let mut free = self.free.lock().unwrap().take();
            if self.hang == Hang::Connect {
                self.reached.send(()).unwrap();
                free.take().unwrap().recv().unwrap();
                if self.breaks {
                    return Err("no route".into());
                }
            }
            Ok(Response {
                status: 200,
                range_start: None,
                total: Some(self.data.len() as u64),
                body: Box::new(StallingBody {
                    data: io::Cursor::new(self.data.clone()),
                    breaks: self.breaks,
                    reached: self.reached.clone(),
                    free,
                }),
            })
        }

        fn get_text(&self, _: &str, _: Option<&str>) -> Result<TextResponse, String> {
            unreachable!("a download asks for no text")
        }
    }

    /// Downloads the first file through a server that hangs, calls `meanwhile` during the hang,
    /// and hands over the thread's end: what it was, what `finished` returned, and the downloads.
    fn hung(
        dir: &TempDir,
        hang: Hang,
        breaks: bool,
        meanwhile: impl FnOnce(&mut Downloads),
    ) -> (String, Option<&'static str>, Downloads) {
        let set = Set::new();
        let (reached, at_hang) = mpsc::channel();
        let (go, free) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let server = Stalling {
            hang,
            breaks,
            data: set.a.clone(),
            reached,
            free: Mutex::new(Some(free)),
        };
        let mut downloads = Downloads::default();
        downloads.start(
            "m",
            vec![set.a()],
            dir.0.clone(),
            Arc::new(HttpFetch(server)),
            move |report| tx.send(report).unwrap(),
        );
        at_hang.recv_timeout(Duration::from_secs(10)).unwrap();
        meanwhile(&mut downloads);
        go.send(()).unwrap();
        loop {
            match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                Report::Progress { done, total } => downloads.progress(done, total),
                Report::Finished(result) => {
                    let end = format!("{result:?}");
                    let next = downloads.finished(result);
                    return (end, next, downloads);
                }
            }
        }
    }

    #[test]
    fn a_hang_that_breaks_after_a_cancel_is_no_failure_and_without_one_it_is() {
        for hang in [Hang::Connect, Hang::Read] {
            let dir = TempDir::new("set-hang-breaks");
            let (end, next, downloads) = hung(&dir, hang, true, Downloads::cancel);
            assert!(end.contains("Network"), "{hang:?}: the late error, {end}");
            assert_eq!(next, None);
            assert_eq!(downloads.running(), None);
            assert_eq!(
                downloads.state("m", false),
                ModelState::Missing,
                "{hang:?}: cancelled"
            );

            let dir = TempDir::new("set-hang-fails");
            let (_, _, downloads) = hung(&dir, hang, true, |_| {});
            assert!(
                matches!(
                    downloads.state("m", false),
                    ModelState::Failed(DownloadFailure {
                        cause: FailureCause::Network,
                        ..
                    })
                ),
                "{hang:?}: not cancelled"
            );
        }
    }

    #[test]
    fn a_hang_that_breaks_after_a_switch_fails_neither_model() {
        let dir = TempDir::new("set-hang-switch");
        let (end, next, downloads) = hung(&dir, Hang::Read, true, |downloads| {
            downloads.start(
                "n",
                vec![Set::new().b()],
                PathBuf::new(),
                Arc::new(Arc::<Gate>::default()),
                |_| {},
            );
        });
        assert!(end.contains("Network"), "{end}");
        assert_eq!(next, Some("n"));
        for id in ["m", "n"] {
            assert_eq!(downloads.state(id, false), ModelState::Missing, "{id}");
        }
    }

    #[test]
    fn a_cancelled_hang_that_goes_on_installs_nothing() {
        for hang in [Hang::Connect, Hang::Read] {
            let dir = TempDir::new("set-hang-goes-on");
            let files = [Set::new().a()];
            let (end, _, downloads) = hung(&dir, hang, false, Downloads::cancel);
            assert!(end.contains("Cancelled"), "{hang:?}: {end}");
            assert!(!present(&dir.0, &files));
            assert_eq!(downloads.state("m", false), ModelState::Missing);

            let (end, _, downloads) = hung(&dir, hang, false, |_| {});
            assert!(end.starts_with("Ok"), "{hang:?}: {end}");
            let there = present(&dir.0, &files);
            assert_eq!(downloads.state("m", there), ModelState::Ready);
        }
    }

    /// The thread has ended, but its owner hears the cancel before the report.
    #[test]
    fn a_cancel_before_the_end_is_heard_wins_over_any_error_but_not_over_the_files() {
        let errors = [
            DownloadError::Network("timed out".into()),
            DownloadError::Http(503),
            DownloadError::Disk(ErrorKind::StorageFull.into()),
            DownloadError::Corrupt,
        ];
        for error in errors {
            let name = format!("{error:?}");
            let mut rig = Rig::new();
            rig.start("m");
            rig.downloads.cancel();
            assert_eq!(rig.end_as(Err(error)), None);
            assert_eq!(
                rig.downloads.state("m", false),
                ModelState::Missing,
                "{name}"
            );
        }
        let mut rig = Rig::new();
        rig.start("m");
        rig.downloads.cancel();
        assert_eq!(rig.end_as(Ok(())), None);
        assert_eq!(rig.downloads.state("m", true), ModelState::Ready);
        assert_eq!(rig.downloads.state("m", false), ModelState::Missing);
    }

    #[test]
    fn a_download_after_a_cancelled_one_can_fail() {
        let mut rig = Rig::new();
        rig.start("m");
        rig.downloads.cancel();
        assert_eq!(rig.until_finished(), None);
        *rig.gate.fail.lock().unwrap() = Some(DownloadError::Http(404));
        rig.gate.release.store(true, Ordering::SeqCst);
        rig.start("m");
        assert_eq!(rig.until_finished(), None);
        assert!(matches!(
            rig.downloads.state("m", false),
            ModelState::Failed(_)
        ));
    }

    #[test]
    fn the_same_model_started_while_it_stops_goes_on() {
        let mut rig = Rig::new();
        rig.start("m");
        rig.downloads.cancel();
        rig.start("m");
        assert_eq!(
            rig.downloads.state("m", false),
            ModelState::Downloading {
                done: 0,
                total: TOTAL
            }
        );
        rig.gate.release.store(true, Ordering::SeqCst);
        assert_eq!(
            rig.until_finished(),
            Some("m"),
            "once more, in case the thread took the cancel"
        );
    }

    #[test]
    fn a_late_error_of_a_download_that_goes_on_is_no_failure() {
        let mut rig = Rig::new();
        rig.start("m");
        rig.downloads.cancel();
        rig.start("m");
        rig.gate.release.store(true, Ordering::SeqCst);
        let late = Err(DownloadError::Network("timed out".into()));
        assert_eq!(rig.end_as(late), Some("m"));
        assert_eq!(rig.downloads.state("m", false), ModelState::Missing);
    }

    #[test]
    fn a_failure_reads_as_its_cause() {
        let of = |error: DownloadError| DownloadFailure::of(&error).map(|f| f.cause);
        assert_eq!(of(DownloadError::Cancelled), None);
        assert_eq!(
            of(DownloadError::Network("x".into())),
            Some(FailureCause::Network)
        );
        assert_eq!(
            of(DownloadError::Http(500)),
            Some(FailureCause::Server(500))
        );
        assert_eq!(of(DownloadError::Corrupt), Some(FailureCause::Corrupt));
        assert_eq!(
            of(DownloadError::Disk(ErrorKind::StorageFull.into())),
            Some(FailureCause::DiskFull)
        );
        assert_eq!(
            of(DownloadError::Disk(ErrorKind::QuotaExceeded.into())),
            Some(FailureCause::DiskFull)
        );
        assert_eq!(
            of(DownloadError::Disk(ErrorKind::PermissionDenied.into())),
            Some(FailureCause::Disk)
        );
    }

    #[test]
    fn a_failure_shows_the_error_as_written() {
        for (error, shown) in [
            (
                DownloadError::Network("no route to host".into()),
                "no route to host",
            ),
            (DownloadError::Http(404), "404"),
            (
                DownloadError::Disk(io::Error::other("os error 28")),
                "os error 28",
            ),
        ] {
            let written = error.to_string();
            let failure = DownloadFailure::of(&error).unwrap();
            assert_eq!(failure.to_string(), written);
            assert!(written.contains(shown), "{written}");
        }
        let blank = DownloadFailure {
            cause: FailureCause::Unexpected,
            detail: String::new(),
        };
        assert_eq!(blank.to_string(), "", "the cause is not made up into words");
    }

    #[test]
    fn http_fetch_reads_through_download() {
        let dir = TempDir::new("set-http-fetch");
        let set = Set::new();
        let fetch = HttpFetch(set.server());
        let path = fetch
            .fetch(&set.b(), &dir.0, &AtomicBool::new(false), &|_, _| {})
            .unwrap();
        assert_eq!(path, dir.file("codec.gguf"));
        let mut bytes = Vec::new();
        fs::File::open(path)
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        assert_eq!(bytes, set.b);
    }
}
