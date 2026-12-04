//! Looks at files on a few threads of their own, never on gpui's shared background executor: a
//! look on a dead network mount may never return, and each such hang must hold only one of these
//! threads, never the workers the rest of the app (the IPC warm-ups among them) runs on.

use std::collections::HashMap;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, mpsc};

use futures::channel::oneshot;

/// Threads of the app's looker: this many hung paths stop the looks, nothing else.
const THREADS: usize = 4;

/// What a look at `path` finds: its metadata, `None` when it is not there. A look already under
/// way for the same path is shared, so a path is never queued twice, across all windows and
/// openings.
pub fn look(path: PathBuf) -> oneshot::Receiver<Option<Metadata>> {
    static LOOKER: OnceLock<Looker<Option<Metadata>>> = OnceLock::new();
    LOOKER
        .get_or_init(|| Looker::new(THREADS, |path| std::fs::metadata(path).ok()))
        .look(path)
}

type Waiting<T> = Arc<Mutex<HashMap<PathBuf, Vec<oneshot::Sender<T>>>>>;

/// A fixed pool of threads that run `look` on queued paths, once per path in flight.
struct Looker<T> {
    waiting: Waiting<T>,
    queue: mpsc::Sender<PathBuf>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<T: Clone + Send + 'static> Looker<T> {
    fn new(threads: usize, look: impl Fn(&Path) -> T + Send + Sync + 'static) -> Self {
        let (queue, paths) = mpsc::channel::<PathBuf>();
        let paths = Arc::new(Mutex::new(paths));
        let waiting: Waiting<T> = Arc::default();
        let look = Arc::new(look);
        for n in 0..threads {
            let (paths, waiting, look) = (paths.clone(), waiting.clone(), look.clone());
            let started = std::thread::Builder::new()
                .name(format!("file-look-{n}"))
                .spawn(move || {
                    loop {
                        let Ok(path) = locked(&paths).recv() else {
                            return;
                        };
                        let found = look(&path);
                        let waiters = locked(&waiting).remove(&path).unwrap_or_default();
                        for waiter in waiters {
                            let _ = waiter.send(found.clone());
                        }
                    }
                });
            if let Err(error) = started {
                log::warn!("clipboard: no thread to look at files: {error}");
            }
        }
        Self { waiting, queue }
    }

    fn look(&self, path: PathBuf) -> oneshot::Receiver<T> {
        let (answer, found) = oneshot::channel();
        let mut waiting = locked(&self.waiting);
        let waiters = waiting.entry(path.clone()).or_default();
        waiters.push(answer);
        if waiters.len() == 1 {
            let _ = self.queue.send(path);
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::executor::block_on;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    /// A looker whose look of `/hung` waits for `release`, counting every look it runs.
    fn with_hung_path(threads: usize) -> (Looker<bool>, mpsc::Sender<()>, Arc<AtomicUsize>) {
        let (release, hung) = mpsc::channel::<()>();
        let hung = Mutex::new(hung);
        let looks = Arc::new(AtomicUsize::new(0));
        let counted = looks.clone();
        let looker = Looker::new(threads, move |path| {
            counted.fetch_add(1, Ordering::SeqCst);
            if path == Path::new("/hung") {
                let _ = locked(&hung).recv();
            }
            path != Path::new("/gone")
        });
        (looker, release, looks)
    }

    /// The answer of `found`, or `None` when none came within a second.
    fn answer<T: Send + 'static>(found: oneshot::Receiver<T>) -> Option<T> {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(block_on(found));
        });
        receiver.recv_timeout(Duration::from_secs(1)).ok()?.ok()
    }

    #[test]
    fn a_hung_path_holds_one_thread_and_the_others_go_on() {
        let (looker, _release, _) = with_hung_path(2);
        let hung = looker.look("/hung".into());
        assert_eq!(answer(looker.look("/there".into())), Some(true));
        assert_eq!(answer(looker.look("/gone".into())), Some(false));
        assert_eq!(answer(hung), None);
    }

    #[test]
    fn a_path_in_flight_is_queued_once_and_every_asker_gets_the_answer() {
        let (looker, release, looks) = with_hung_path(2);
        let first = looker.look("/hung".into());
        let second = looker.look("/hung".into());
        let third = looker.look("/hung".into());
        // Asked again and again, a hung path still holds only the one thread.
        assert_eq!(answer(looker.look("/there".into())), Some(true));
        release.send(()).unwrap();
        assert_eq!(answer(first), Some(true));
        assert_eq!(answer(second), Some(true));
        assert_eq!(answer(third), Some(true));
        assert_eq!(looks.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_finished_look_is_run_again_when_asked_again() {
        let (looker, _release, looks) = with_hung_path(1);
        assert_eq!(answer(looker.look("/there".into())), Some(true));
        assert_eq!(answer(looker.look("/there".into())), Some(true));
        assert_eq!(looks.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn as_many_hung_paths_as_threads_stop_only_the_looks() {
        let (looker, release, _) = with_hung_path(1);
        let hung = looker.look("/hung".into());
        let waiting = looker.look("/there".into());
        assert_eq!(answer(waiting), None, "queued behind the hung look");
        release.send(()).unwrap();
        assert_eq!(answer(hung), Some(true));
        assert_eq!(answer(looker.look("/there".into())), Some(true));
    }

    #[test]
    fn the_app_looker_tells_a_file_that_is_there_from_one_that_is_not() {
        let file = std::env::current_exe().unwrap();
        assert!(block_on(look(file)).unwrap().is_some());
        let gone = std::env::temp_dir().join(format!("toolcrab-gone-{}", uuid::Uuid::new_v4()));
        assert!(block_on(look(gone)).unwrap().is_none());
    }
}
