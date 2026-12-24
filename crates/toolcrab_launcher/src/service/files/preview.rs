//! Gets the picture of the one file the UI shows large, on a thread of its own: the system can take
//! seconds for one. Only the newest picture is kept.
//! No log line holds a name, a path or the system's text.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;

use super::super::launcher::Launcher;
use super::{roots, walk};

/// Why there is no picture of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoPicture {
    /// The file or the listing of its folder is not downloaded, and a picture would download it.
    InCloud,
    /// The file was not found: it was deleted, or its disk is not connected.
    Gone,
    /// The system has none, or did not let the file be looked at.
    Unavailable,
}

/// The answer to one [`Pictures::ask`].
pub struct Picture {
    /// The number `ask` gave.
    pub generation: u64,
    pub path: PathBuf,
    /// A PNG.
    pub image: Result<Vec<u8>, NoPicture>,
}

type OnChange = Arc<dyn Fn() + Send + Sync>;

struct Request {
    generation: u64,
    path: PathBuf,
    width: f64,
    height: f64,
    scale: f64,
}

#[derive(Default)]
struct Inner {
    /// Raised by every request, by `forget` and at the end: only the answer to this one counts.
    newest: u64,
    /// The newest request, until its work starts.
    waiting: Option<Request>,
    latest: Option<Arc<Picture>>,
    /// The thread exists.
    working: bool,
    /// The owner is gone: the thread ends.
    is_over: bool,
}

struct Shared {
    launcher: Arc<Launcher>,
    /// Never held during a call to the system or to `on_change`.
    inner: Mutex<Inner>,
    /// Goes with `inner`: a request waits or the owner is gone.
    changed: Condvar,
    on_change: Mutex<Option<OnChange>>,
    /// The last request the thread is done with.
    #[cfg(test)]
    ended: std::sync::atomic::AtomicU64,
}

/// The pictures of files, one at a time. Every method may be called on any thread and returns at
/// once. The thread starts with the first request and ends after this is dropped.
pub struct Pictures {
    shared: Arc<Shared>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Pictures {
    /// Takes the pictures from the system of `launcher`.
    pub fn new(launcher: Arc<Launcher>) -> Self {
        Self {
            shared: Arc::new(Shared {
                launcher,
                inner: Mutex::default(),
                changed: Condvar::new(),
                on_change: Mutex::default(),
                #[cfg(test)]
                ended: Default::default(),
            }),
        }
    }

    /// Asks for a picture of the file at `path` that fits in `width` × `height` points at `scale`
    /// pixels per point, and returns the generation of this request, larger than any before. Its
    /// answer comes once, as [`Pictures::latest`], unless a newer request or a
    /// [`Pictures::forget`] comes first. A request that still waits then is never worked on.
    pub fn ask(&self, path: &Path, width: f64, height: f64, scale: f64) -> u64 {
        let mut inner = lock(&self.shared.inner);
        inner.newest += 1;
        let generation = inner.newest;
        inner.waiting = Some(Request {
            generation,
            path: path.to_path_buf(),
            width,
            height,
            scale,
        });
        self.shared.changed.notify_all();
        if !inner.working {
            self.shared.spawn(&mut inner);
        }
        generation
    }

    /// The last answer; cheap (a shared pointer). It can be that of an earlier request than the
    /// newest. `None` before the first one and after a [`Pictures::forget`].
    pub fn latest(&self) -> Option<Arc<Picture>> {
        lock(&self.shared.inner).latest.clone()
    }

    /// Sets the one callback that runs, on the thread of the pictures, after a new answer came.
    pub fn on_change(&self, callback: impl Fn() + Send + Sync + 'static) {
        *lock(&self.shared.on_change) = Some(Arc::new(callback));
    }

    /// Drops the last answer and the requests without one. Does not call `on_change`.
    pub fn forget(&self) {
        let mut inner = lock(&self.shared.inner);
        inner.newest += 1;
        inner.waiting = None;
        inner.latest = None;
    }
}

impl Drop for Pictures {
    fn drop(&mut self) {
        self.forget();
        lock(&self.shared.inner).is_over = true;
        self.shared.changed.notify_all();
    }
}

impl Shared {
    fn spawn(self: &Arc<Self>, inner: &mut Inner) {
        let worker = Worker(self.clone());
        let thread = thread::Builder::new()
            .name("toolcrab-launcher-picture".into())
            .spawn(move || worker.work());
        inner.working = thread.is_ok();
        if let Err(error) = thread {
            log::error!("no thread to get the pictures of files: {error}");
        }
    }

    /// Waits for the next request; `None` when the owner is gone.
    fn next(&self) -> Option<Request> {
        let idle = |inner: &mut Inner| !inner.is_over && inner.waiting.is_none();
        let waited = self.changed.wait_while(lock(&self.inner), idle);
        let mut inner = waited.unwrap_or_else(PoisonError::into_inner);
        inner.waiting.take()
    }

    fn answer(&self, request: Request) {
        let image = self.picture(&request);
        {
            let mut inner = lock(&self.inner);
            if inner.newest != request.generation {
                return;
            }
            inner.latest = Some(Arc::new(Picture {
                generation: request.generation,
                path: request.path,
                image,
            }));
        }
        let on_change = lock(&self.on_change).clone();
        if let Some(on_change) = on_change {
            on_change();
        }
    }

    fn picture(&self, request: &Request) -> Result<Vec<u8>, NoPicture> {
        let system = self.launcher.system();
        match system.is_cloud_only(&request.path) {
            Ok(false) => {}
            Ok(true) => return Err(NoPicture::InCloud),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(NoPicture::Gone),
            Err(error) if roots::is_not_downloaded(&error) => return Err(NoPicture::InCloud),
            // It may be in the cloud, so no picture is asked for.
            Err(error) => {
                log::debug!("cannot look at a file for its picture: {}", error.kind());
                return Err(NoPicture::Unavailable);
            }
        }
        let (width, height, scale) = (request.width, request.height, request.scale);
        system
            .picture(&request.path, width, height, scale)
            .map_err(|_| {
                log::debug!("the system gave no picture of a file");
                NoPicture::Unavailable
            })
    }
}

/// Lives as long as the thread. When that panics, as in the callback of [`Pictures::on_change`],
/// another one takes its place.
struct Worker(Arc<Shared>);

impl Worker {
    fn work(self) {
        // A look at a file can download the listing of its folder.
        walk::forbid_downloads();
        while let Some(request) = self.0.next() {
            #[cfg(test)]
            let generation = request.generation;
            self.0.answer(request);
            #[cfg(test)]
            self.0
                .ended
                .store(generation, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if thread::panicking() {
            self.0.spawn(&mut lock(&self.0.inner));
        }
    }
}

#[cfg(test)]
mod tests;
