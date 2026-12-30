//! A watcher lease for a sampler thread: the thread reads only while someone holds the lease, which
//! every draw of a view and every command renews, and sleeps without waking otherwise.
//! [`SamplerThread`] runs such a thread and stops it at once. [`Warmup`] runs a command's cold
//! one-off reading on a worker, one at a time, and [`stale`] says when a reading is too old for it.

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// True while a lease that ends at `until` covers `now`.
pub fn lease_active(until: Option<Instant>, now: Instant) -> bool {
    until.is_some_and(|until| now < until)
}

/// How long a one-off reading still answers a command: long enough for one prepared on a
/// worker just before the command, too short to pass off an old reading as now.
pub const FRESH: Duration = Duration::from_secs(1);

/// Whether a reading taken at `taken` (`None`: none yet) is too old to answer a command at
/// `now`, so a warm-up must read again.
pub fn stale(taken: Option<Instant>, now: Instant) -> bool {
    taken.is_none_or(|taken| now.saturating_duration_since(taken) > FRESH)
}

/// One cold reading at a time for one feature's commands.
#[derive(Default)]
pub struct Warmup(Mutex<()>);

impl Warmup {
    /// Runs `read` when `needed()` still holds once any warm-up in progress has ended, so
    /// requests that arrive together share one reading. True when `read` ran.
    pub fn run(&self, needed: impl FnOnce() -> bool, read: impl FnOnce()) -> bool {
        let _one = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !needed() {
            return false;
        }
        read();
        true
    }
}

/// Where a lease reads the time ([`Instant::now`], or a fake in tests).
type Clock = Box<dyn Fn() -> Instant + Send + Sync>;

#[derive(Default)]
struct State {
    until: Option<Instant>,
    stopping: bool,
}

/// The lease and the stop flag one sampler thread waits on.
pub struct Lease {
    length: Duration,
    clock: Clock,
    state: Mutex<State>,
    wake: Condvar,
}

fn lock(mutex: &Mutex<State>) -> MutexGuard<'_, State> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Lease {
    /// A lease that each renewal extends to `length` from then.
    pub fn new(length: Duration) -> Self {
        Self::with_clock(length, Box::new(Instant::now))
    }

    fn with_clock(length: Duration, clock: Clock) -> Self {
        Self {
            length,
            clock,
            state: Mutex::default(),
            wake: Condvar::new(),
        }
    }

    /// Holds the lease for its length from now and wakes the sampler when it had run out.
    pub fn renew(&self) {
        self.hold_for(self.length);
    }

    /// Holds the lease for `length` from now (replacing a later end), like [`Lease::renew`].
    pub fn hold_for(&self, length: Duration) {
        let mut state = lock(&self.state);
        let now = (self.clock)();
        let was_active = lease_active(state.until, now);
        state.until = Some(now + length);
        if !was_active {
            self.wake.notify_all();
        }
    }

    pub fn is_active(&self) -> bool {
        lease_active(lock(&self.state).until, (self.clock)())
    }

    pub fn end(&self) {
        lock(&self.state).until = None;
    }

    /// For the sampler thread: blocks until the lease is held (true) or the thread is to stop
    /// (false). Each time it finds no lease it calls `idle` (without holding the lease's lock)
    /// before it sleeps, so the next reading can start fresh.
    pub fn wait_for_lease(&self, mut idle: impl FnMut()) -> bool {
        loop {
            if let Some(go_on) = self.decided(&lock(&self.state)) {
                return go_on;
            }
            idle();
            let state = lock(&self.state);
            if self.decided(&state).is_none() {
                drop(
                    self.wake
                        .wait(state)
                        .unwrap_or_else(|poisoned| poisoned.into_inner()),
                );
            }
        }
    }

    /// For the sampler thread, between two readings: sleeps `gap`, less when the thread is to
    /// stop or an expired lease is renewed. False when the thread is to stop.
    pub fn pause(&self, gap: Duration) -> bool {
        let state = lock(&self.state);
        if state.stopping {
            return false;
        }
        let (state, _) = self
            .wake
            .wait_timeout(state, gap)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        !state.stopping
    }

    /// `Some(false)` to stop, `Some(true)` while the lease is held, `None` to wait.
    fn decided(&self, state: &State) -> Option<bool> {
        if state.stopping {
            Some(false)
        } else if lease_active(state.until, (self.clock)()) {
            Some(true)
        } else {
            None
        }
    }

    fn set_stopping(&self, stopping: bool) {
        lock(&self.state).stopping = stopping;
        self.wake.notify_all();
    }
}

/// A sampler thread that waits on a [`Lease`]; stopped and joined by [`SamplerThread::stop`] or on
/// drop.
pub struct SamplerThread {
    lease: Arc<Lease>,
    thread: Option<JoinHandle<()>>,
}

impl SamplerThread {
    /// Starts `run` (a loop around [`Lease::wait_for_lease`] and [`Lease::pause`]) on a thread
    /// called `name`.
    pub fn spawn(
        name: &str,
        lease: Arc<Lease>,
        run: impl FnOnce() + Send + 'static,
    ) -> std::io::Result<Self> {
        lease.set_stopping(false);
        let thread = thread::Builder::new().name(name.into()).spawn(run)?;
        Ok(Self {
            lease,
            thread: Some(thread),
        })
    }

    /// Tells the thread to stop, wakes it and waits for it to end; a second call does nothing.
    pub fn stop(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.lease.set_stopping(true);
            let _ = thread.join();
        }
    }
}

impl Drop for SamplerThread {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    const LENGTH: Duration = Duration::from_secs(6);
    const NS: Duration = Duration::from_nanos(1);

    /// A lease on a clock that moves only when the test says so.
    fn fake() -> (Arc<Lease>, Arc<Mutex<Instant>>) {
        let now = Arc::new(Mutex::new(Instant::now()));
        let clock = now.clone();
        let lease = Lease::with_clock(LENGTH, Box::new(move || *clock.lock().unwrap()));
        (Arc::new(lease), now)
    }

    fn advance(now: &Mutex<Instant>, by: Duration) {
        let mut now = now.lock().unwrap();
        *now += by;
    }

    #[test]
    fn a_reading_is_fresh_up_to_fresh_and_stale_after_or_without_one() {
        let now = Instant::now();
        assert!(stale(None, now), "none yet: warm up");
        assert!(!stale(Some(now), now), "just taken");
        assert!(!stale(Some(now - FRESH / 2), now));
        assert!(
            !stale(Some(now - FRESH), now),
            "exactly FRESH old still answers"
        );
        assert!(stale(Some(now - FRESH - NS), now));
        assert!(stale(Some(now - FRESH * 60), now));
        assert!(
            !stale(Some(now + NS), now),
            "a clock step back is not stale"
        );
    }

    #[test]
    fn a_warmup_reads_only_when_needed() {
        let warmup = Warmup::default();
        let mut reads = 0;
        assert!(!warmup.run(|| false, || reads += 1));
        assert!(warmup.run(|| true, || reads += 1));
        assert_eq!(reads, 1);
    }

    #[test]
    fn requests_arriving_during_a_warmup_share_its_reading() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let warmup = Arc::new(Warmup::default());
        let fresh = Arc::new(AtomicBool::new(false));
        let reads = Arc::new(AtomicUsize::new(0));
        let (started, wait_started) = mpsc::channel();
        let (release, wait_release) = mpsc::channel::<()>();
        let first = {
            let (warmup, fresh, reads) = (warmup.clone(), fresh.clone(), reads.clone());
            thread::spawn(move || {
                warmup.run(
                    || !fresh.load(Ordering::SeqCst),
                    || {
                        started.send(()).unwrap();
                        wait_release.recv().unwrap();
                        reads.fetch_add(1, Ordering::SeqCst);
                        fresh.store(true, Ordering::SeqCst);
                    },
                )
            })
        };
        wait_started.recv().unwrap();
        let others: Vec<_> = (0..3)
            .map(|_| {
                let (warmup, fresh, reads) = (warmup.clone(), fresh.clone(), reads.clone());
                thread::spawn(move || {
                    warmup.run(
                        || !fresh.load(Ordering::SeqCst),
                        || {
                            reads.fetch_add(1, Ordering::SeqCst);
                        },
                    )
                })
            })
            .collect();
        thread::sleep(Duration::from_millis(20));
        assert_eq!(reads.load(Ordering::SeqCst), 0, "the others wait");
        release.send(()).unwrap();
        assert!(first.join().unwrap());
        for other in others {
            assert!(!other.join().unwrap(), "found the shared reading fresh");
        }
        assert_eq!(reads.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_lease_covers_until_its_end_exactly() {
        let now = Instant::now();
        assert!(!lease_active(None, now));
        assert!(lease_active(Some(now + NS), now));
        assert!(!lease_active(Some(now), now), "at the end it is over");
        assert!(!lease_active(Some(now - NS), now));
    }

    #[test]
    fn a_renewal_holds_for_the_length_and_not_a_nanosecond_more() {
        let (lease, now) = fake();
        assert!(!lease.is_active(), "none at first");
        lease.renew();
        assert!(lease.is_active());
        advance(&now, LENGTH - NS);
        assert!(lease.is_active(), "the last nanosecond");
        advance(&now, NS);
        assert!(!lease.is_active(), "at the end");
        advance(&now, Duration::from_secs(3600));
        assert!(!lease.is_active());
    }

    #[test]
    fn a_renewal_counts_from_now_whether_or_not_the_lease_had_run_out() {
        let (lease, now) = fake();
        lease.renew();
        advance(&now, Duration::from_secs(5));
        lease.renew();
        advance(&now, Duration::from_secs(5));
        assert!(lease.is_active(), "renewed at 5 s, holds to 11 s");
        advance(&now, Duration::from_secs(1));
        assert!(!lease.is_active());
        lease.renew();
        advance(&now, LENGTH - NS);
        assert!(lease.is_active(), "renewed after it ran out");
    }

    #[test]
    fn hold_for_sets_another_length_and_a_shorter_one_replaces_a_longer() {
        let (lease, now) = fake();
        lease.hold_for(Duration::from_secs(3600));
        advance(&now, Duration::from_secs(3599));
        assert!(lease.is_active());
        lease.hold_for(Duration::ZERO);
        assert!(!lease.is_active(), "a zero hold ends it now");
        lease.renew();
        lease.end();
        assert!(!lease.is_active(), "ended");
    }

    #[test]
    fn with_a_lease_the_wait_returns_at_once_without_idling() {
        let (lease, _) = fake();
        lease.renew();
        let mut idled = 0;
        assert!(lease.wait_for_lease(|| idled += 1));
        assert_eq!(idled, 0);
    }

    #[test]
    fn a_stopping_thread_is_told_so_by_the_wait_and_the_pause() {
        let (lease, _) = fake();
        lease.renew();
        lease.set_stopping(true);
        let mut idled = 0;
        assert!(
            !lease.wait_for_lease(|| idled += 1),
            "stop wins over a lease"
        );
        assert_eq!(idled, 0);
        assert!(!lease.pause(Duration::from_secs(3600)), "no sleep at all");
    }

    #[test]
    fn without_a_lease_the_thread_idles_and_sleeps_until_a_renewal_wakes_it() {
        let (lease, _) = fake();
        let (idled, idle_seen) = mpsc::channel();
        let (woke, woken) = mpsc::channel();
        let worker = lease.clone();
        let sampler = SamplerThread::spawn("lease-test", lease.clone(), move || {
            woke.send(worker.wait_for_lease(|| idled.send(()).unwrap()))
                .unwrap();
        })
        .unwrap();
        idle_seen.recv().unwrap();
        lease.renew();
        assert!(woken.recv().unwrap(), "woken by the renewal");
        drop(sampler);
    }

    #[test]
    fn stopping_wakes_a_thread_that_waits_for_a_lease_or_pauses() {
        let (lease, _) = fake();
        let (sent, results) = mpsc::channel();
        let worker = lease.clone();
        let mut sampler = SamplerThread::spawn("lease-test", lease.clone(), move || {
            sent.send(worker.wait_for_lease(|| {})).unwrap();
        })
        .unwrap();
        sampler.stop();
        assert!(!results.recv().unwrap());
        sampler.stop();

        lease.renew();
        let worker = lease.clone();
        let (sent, results) = mpsc::channel();
        let sampler = SamplerThread::spawn("lease-test", lease.clone(), move || {
            sent.send(worker.wait_for_lease(|| {})).unwrap();
            sent.send(worker.pause(Duration::from_secs(3600))).unwrap();
        })
        .unwrap();
        assert!(
            results.recv().unwrap(),
            "a new start clears the earlier stop"
        );
        drop(sampler);
        assert!(
            !results.recv().unwrap(),
            "dropping ends the hour-long pause"
        );
    }
}
