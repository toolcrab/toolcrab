//! Running a short piece of work on the main thread from any thread, for the APIs that assert
//! the main queue (Text Input Sources).

use std::ffi::c_void;
use std::sync::mpsc;
use std::time::Duration;

use objc2::MainThreadMarker;

unsafe extern "C" {
    /// The main queue; `dispatch_get_main_queue()` is a C macro over this symbol.
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

type Job = Box<dyn FnOnce() + Send>;

extern "C" fn run_job(context: *mut c_void) {
    // SAFETY: `context` is the `Box<Job>` leaked in `on_main`, handed to this function once.
    let job = unsafe { Box::from_raw(context.cast::<Job>()) };
    job();
}

/// Runs `work` on the main thread and returns its result: at once on the main thread, else
/// through the main queue. `None` when the main thread did not run it within `wait`; it then
/// may still run later and its result is dropped. Waiting asynchronously with a limit, not
/// `dispatch_sync`: the main thread may itself be waiting for the calling thread.
pub(crate) fn on_main<T: Send + 'static>(
    wait: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    if MainThreadMarker::new().is_some() {
        return Some(work());
    }
    let (sender, result) = mpsc::sync_channel(1);
    let job: Box<Job> = Box::new(Box::new(move || {
        let _ = sender.send(work());
    }));
    // SAFETY: the main queue lives for the whole process; `run_job` takes back the box once.
    unsafe {
        dispatch_async_f(
            &raw const _dispatch_main_q,
            Box::into_raw(job).cast(),
            run_job,
        )
    };
    result.recv_timeout(wait).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_main_queue_nobody_serves_times_out_instead_of_hanging() {
        // The test harness never serves the main queue, so only the timeout path can run here.
        let started = std::time::Instant::now();
        let ran = std::thread::spawn(|| on_main(Duration::from_millis(50), || 7))
            .join()
            .unwrap();
        assert_eq!(ran, None);
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
