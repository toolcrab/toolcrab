//! What the tests share, here and (feature `test-support`) in the crates that use the service: a
//! hand-moved clock for the holder, engine clocks that block or never wait, and the parts of a
//! service over fakes.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use toolcrab_engine_kit::Clock;
use toolcrab_fetch::set::Fetch;
use toolcrab_llm::fake;

use crate::holder::TextHolder;
use crate::service::{MakeParts, Parts};

/// Makes, at each start, the parts over `models`, `fetch` and the one `holder`, on a machine of
/// 16 GiB.
pub fn parts(models: PathBuf, fetch: Arc<dyn Fetch>, holder: Arc<dyn TextHolder>) -> MakeParts {
    Box::new(move || {
        let holder = holder.clone();
        Ok(Parts {
            models: models.clone(),
            fetch: fetch.clone(),
            memory: Some(16 << 30),
            holder: Box::new(move || Ok(holder.clone())),
        })
    })
}

/// Wall time moved by hand, waking the waiting threads.
#[derive(Default)]
pub struct HandClock {
    now: AtomicU64,
    wakers: Mutex<Vec<Box<dyn Fn() + Send + Sync>>>,
}

impl HandClock {
    pub fn advance(&self, ms: u64) {
        self.now.fetch_add(ms, Ordering::SeqCst);
        for wake in lock(&self.wakers).iter() {
            wake();
        }
    }
}

impl Clock for HandClock {
    fn now_ms(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
    fn on_jump(&self, wake: Box<dyn Fn() + Send + Sync>) {
        lock(&self.wakers).push(wake);
    }
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// An engine clock whose sleeps block until the test lets one pass, telling it each start.
pub struct Gate {
    pub started: Mutex<mpsc::Sender<()>>,
    pub pass: Mutex<mpsc::Receiver<()>>,
}

impl Gate {
    /// The gate, the starts it reports and the sender that lets one sleep pass.
    pub fn new() -> (Self, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (started, starts) = mpsc::channel();
        let (pass, passes) = mpsc::channel();
        let gate = Self {
            started: Mutex::new(started),
            pass: Mutex::new(passes),
        };
        (gate, starts, pass)
    }
}

impl fake::Clock for Gate {
    fn sleep(&self, duration: Duration) {
        if duration.is_zero() {
            return;
        }
        let _ = lock(&self.started).send(());
        let _ = lock(&self.pass).recv();
    }
}

/// No sleep ever waits.
pub struct NoSleep;

impl fake::Clock for NoSleep {
    fn sleep(&self, _: Duration) {}
}
