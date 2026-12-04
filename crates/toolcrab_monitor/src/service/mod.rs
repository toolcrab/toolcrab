//! The monitor's logic: a sampler thread that reads the machine's load only while someone
//! watches (a lease the UI and the commands renew), the snapshot types and the local-model
//! queries. Must not import gpui.

pub mod history;
pub mod layout;
pub mod models;
pub mod snapshot;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use toolcrab_core::lease::{Lease, SamplerThread, Warmup, stale};
use toolcrab_platform::{CpuTicks, SystemSample};

use history::{Histories, Metric};
use layout::CardId;
use snapshot::{Model, Pressure, Snapshot, clamp_percent, cpu_percent};

/// System numbers are read this often while someone watches.
pub const SYSTEM_EVERY: Duration = Duration::from_secs(2);
/// Loaded models are asked for this often.
pub const MODELS_EVERY: Duration = Duration::from_secs(5);
/// A watcher's renewal keeps the sampler going this long.
pub const LEASE: Duration = Duration::from_secs(6);
/// Between the two CPU readings of a one-off sample (no lease running).
const ONE_OFF_CPU_GAP: Duration = Duration::from_millis(100);

/// Where the numbers come from (the system, or a fake in tests).
pub trait Source: Send + Sync {
    fn system(&self) -> Result<SystemSample>;
    fn models(&self) -> Vec<Model>;
}

pub struct SystemSource;

impl Source for SystemSource {
    fn system(&self) -> Result<SystemSample> {
        toolcrab_platform::system_sample()
    }

    fn models(&self) -> Vec<Model> {
        models::loaded_models()
    }
}

/// The snapshot for two system readings and the models.
pub fn snapshot_of(before: CpuTicks, sample: &SystemSample, models: Vec<Model>) -> Snapshot {
    let (swap_used, swap_total) = sample.swap.unwrap_or((0, 0));
    Snapshot {
        cpu_percent: cpu_percent(before, sample.cpu),
        gpu_percent: sample.gpu_percent.map(clamp_percent),
        memory_used: sample.memory_used.min(sample.memory_total),
        memory_total: sample.memory_total,
        pressure: Pressure::from_platform(sample.memory_pressure),
        swap_used,
        swap_total,
        models,
    }
}

pub type OnChange = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct State {
    snapshot: Option<Snapshot>,
    /// When `snapshot` was stored.
    taken: Option<Instant>,
    histories: Histories,
}

/// What the sampler, the UI and the commands share; lives as long as the feature.
pub struct Shared {
    state: Mutex<State>,
    lease: Arc<Lease>,
    source: Box<dyn Source>,
    warmup: Warmup,
    models: AtomicBool,
    /// The card order and the full-width cards (`[monitor] cards`, `wide`).
    layout: Mutex<(Vec<CardId>, Vec<CardId>)>,
    on_change: Mutex<Option<OnChange>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Shared {
    pub fn new(source: Box<dyn Source>) -> Self {
        Self {
            state: Mutex::default(),
            lease: Arc::new(Lease::new(LEASE)),
            source,
            warmup: Warmup::default(),
            models: AtomicBool::new(true),
            layout: Mutex::new((CardId::ALL.to_vec(), CardId::DEFAULT_WIDE.to_vec())),
            on_change: Mutex::new(None),
        }
    }

    pub fn set_on_change(&self, on_change: OnChange) {
        *lock(&self.on_change) = Some(on_change);
    }

    fn notify(&self) {
        let on_change = lock(&self.on_change).clone();
        if let Some(on_change) = on_change {
            on_change();
        }
    }

    /// `[monitor] models`: whether the local runners are asked.
    pub fn set_models(&self, on: bool) {
        self.models.store(on, Ordering::SeqCst);
        if !on {
            if let Some(snapshot) = lock(&self.state).snapshot.as_mut() {
                snapshot.models.clear();
            }
            self.notify();
        }
    }

    pub fn shows_models(&self) -> bool {
        self.models.load(Ordering::SeqCst)
    }

    /// Asks for samples for `LEASE` from now and wakes the sampler.
    pub fn keep_sampling(&self) {
        self.lease.renew();
    }

    pub fn is_sampling(&self) -> bool {
        self.lease.is_active()
    }

    pub fn snapshot(&self) -> Option<Snapshot> {
        lock(&self.state).snapshot.clone()
    }

    /// Whether a command can answer with the stored snapshot instead of sampling: the sampler
    /// runs, or the snapshot is fresh (`lease::FRESH`).
    pub fn is_ready(&self) -> bool {
        let sampling = self.is_sampling();
        let state = lock(&self.state);
        state.snapshot.is_some() && (sampling || !stale(state.taken, Instant::now()))
    }

    /// The snapshot a command answers with without sampling (`is_ready`).
    pub fn ready(&self) -> Option<Snapshot> {
        self.is_ready().then(|| self.snapshot()).flatten()
    }

    /// For a worker before a command: samples unless a snapshot is ready, one warm-up at a time.
    pub fn warm(&self) {
        self.warmup.run(
            || !self.is_ready(),
            || {
                if let Err(error) = self.sample_now() {
                    log::warn!("cannot read the system load: {error:#}");
                }
            },
        );
    }

    /// The newest `count` values of `metric`, oldest first.
    pub fn history(&self, metric: Metric, count: usize) -> Vec<f64> {
        lock(&self.state).histories.ring(metric).latest(count)
    }

    /// The card order and the full-width cards.
    pub fn layout(&self) -> (Vec<CardId>, Vec<CardId>) {
        lock(&self.layout).clone()
    }

    pub fn set_layout(&self, order: Vec<CardId>, wide: Vec<CardId>) {
        *lock(&self.layout) = (order, wide);
        self.notify();
    }

    /// A fresh snapshot now, on the caller's thread (two CPU readings `ONE_OFF_CPU_GAP` apart).
    pub fn sample_now(&self) -> Result<Snapshot> {
        let before = self.source.system()?.cpu;
        thread::sleep(ONE_OFF_CPU_GAP);
        let sample = self.source.system()?;
        let models = if self.shows_models() {
            self.source.models()
        } else {
            Vec::new()
        };
        let snapshot = snapshot_of(before, &sample, models);
        self.store(snapshot.clone());
        Ok(snapshot)
    }

    fn store(&self, snapshot: Snapshot) {
        {
            let mut state = lock(&self.state);
            if let Some(gpu) = snapshot.gpu_percent {
                state.histories.ring_mut(Metric::Gpu).push(gpu);
            }
            state
                .histories
                .ring_mut(Metric::Cpu)
                .push(snapshot.cpu_percent);
            let memory = snapshot.memory_percent();
            state.histories.ring_mut(Metric::Memory).push(memory);
            state.snapshot = Some(snapshot);
            state.taken = Some(Instant::now());
        }
        self.notify();
    }

    /// The sampler loop: sleeps without a lease; with one, reads the system every
    /// `SYSTEM_EVERY` and the models every `MODELS_EVERY`.
    fn run(&self) {
        let mut before: Option<CpuTicks> = None;
        let mut models: Vec<Model> = Vec::new();
        let mut models_at: Option<Instant> = None;
        // Without a lease the next sample starts fresh.
        while self.lease.wait_for_lease(|| {
            before = None;
            models_at = None;
        }) {
            match self.source.system() {
                Ok(sample) => {
                    let now = Instant::now();
                    if !self.shows_models() {
                        models.clear();
                    } else if models_at.is_none_or(|at| now.duration_since(at) >= MODELS_EVERY) {
                        models = self.source.models();
                        models_at = Some(now);
                    }
                    let Some(start) = before.replace(sample.cpu) else {
                        // The first reading only starts the CPU count; the next one follows soon.
                        thread::sleep(ONE_OFF_CPU_GAP);
                        continue;
                    };
                    self.store(snapshot_of(start, &sample, models.clone()));
                }
                Err(error) => log::error!("cannot read the system load: {error:#}"),
            }
            if !self.lease.pause(SYSTEM_EVERY) {
                return;
            }
        }
    }
}

/// Runs the sampler thread while it exists.
pub struct Sampler {
    shared: Arc<Shared>,
    thread: SamplerThread,
}

impl Sampler {
    pub fn start(shared: Arc<Shared>) -> Result<Self> {
        let worker = shared.clone();
        let thread = SamplerThread::spawn("toolcrab-monitor", shared.lease.clone(), move || {
            worker.run()
        })?;
        Ok(Self { shared, thread })
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        self.thread.stop();
        {
            let mut state = lock(&self.shared.state);
            state.snapshot = None;
            state.taken = None;
            state.histories.clear();
        }
        self.shared.lease.end();
        self.shared.notify();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    use snapshot::Runner;

    /// Counts reads; each system reading adds 50 busy of 100 ticks.
    #[derive(Default)]
    pub(crate) struct FakeSource {
        pub reads: AtomicUsize,
        pub model_reads: AtomicUsize,
        /// The thread of each system reading.
        pub threads: Mutex<Vec<thread::ThreadId>>,
    }

    impl FakeSource {
        pub(crate) fn reads_on(&self, thread: thread::ThreadId) -> usize {
            lock(&self.threads)
                .iter()
                .filter(|&&on| on == thread)
                .count()
        }
    }

    /// Makes the stored snapshot `by` older.
    pub(crate) fn age(shared: &Shared, by: Duration) {
        let mut state = lock(&shared.state);
        state.taken = state.taken.and_then(|taken| taken.checked_sub(by));
    }

    impl Source for Arc<FakeSource> {
        fn system(&self) -> Result<SystemSample> {
            lock(&self.threads).push(thread::current().id());
            let reads = self.reads.fetch_add(1, Ordering::SeqCst) as u64 + 1;
            Ok(SystemSample {
                cpu: CpuTicks {
                    busy: 50 * reads,
                    total: 100 * reads,
                },
                memory_used: 6,
                memory_total: 8,
                memory_pressure: Some(toolcrab_platform::MemoryPressure::Warning),
                swap: Some((0, 0)),
                gpu_percent: Some(37.0),
            })
        }

        fn models(&self) -> Vec<Model> {
            self.model_reads.fetch_add(1, Ordering::SeqCst);
            vec![Model {
                runner: Runner::Ollama,
                name: "example-chat:7b".into(),
                size_bytes: Some(1),
            }]
        }
    }

    pub(crate) fn shared() -> (Arc<Shared>, Arc<FakeSource>) {
        let source = Arc::new(FakeSource::default());
        (Arc::new(Shared::new(Box::new(source.clone()))), source)
    }

    fn wait_for(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn without_a_lease_the_sampler_reads_nothing() {
        let (shared, source) = shared();
        let sampler = Sampler::start(shared.clone()).unwrap();
        thread::sleep(Duration::from_millis(100));
        assert_eq!(source.reads.load(Ordering::SeqCst), 0);
        assert_eq!(
            source.model_reads.load(Ordering::SeqCst),
            0,
            "no HTTP either"
        );
        assert!(shared.snapshot().is_none());
        drop(sampler);
    }

    #[test]
    fn a_lease_wakes_the_sampler_and_a_snapshot_arrives() {
        let (shared, source) = shared();
        let _sampler = Sampler::start(shared.clone()).unwrap();
        shared.keep_sampling();
        assert!(shared.is_sampling());
        wait_for("a snapshot", || shared.snapshot().is_some());
        let snapshot = shared.snapshot().unwrap();
        assert_eq!(snapshot.pressure, Pressure::Warning);
        assert_eq!(snapshot.gpu_percent, Some(37.0));
        assert_eq!(snapshot.models.len(), 1);
        assert!(source.reads.load(Ordering::SeqCst) >= 1);
        assert_eq!(shared.history(Metric::Gpu, 10), [37.0]);
        assert_eq!(shared.history(Metric::Cpu, 10).len(), 1);
        assert_eq!(shared.history(Metric::Memory, 10), [75.0]);
    }

    #[test]
    fn the_models_switch_stops_asking_the_runners() {
        let (shared, source) = shared();
        shared.set_models(false);
        let snapshot = shared.sample_now().unwrap();
        assert!(snapshot.models.is_empty());
        assert_eq!(source.model_reads.load(Ordering::SeqCst), 0);
        assert_eq!(snapshot.cpu_percent, 50.0, "two readings 100 ms apart");
        shared.set_models(true);
        assert_eq!(shared.sample_now().unwrap().models.len(), 1);
    }

    #[test]
    fn stopping_ends_the_thread_and_empties_the_state() {
        let (shared, _) = shared();
        let sampler = Sampler::start(shared.clone()).unwrap();
        shared.keep_sampling();
        wait_for("a snapshot", || shared.snapshot().is_some());
        let started = Instant::now();
        drop(sampler);
        assert!(
            started.elapsed() < SYSTEM_EVERY,
            "no wait for the next round"
        );
        assert!(shared.snapshot().is_none());
        assert!(!shared.is_sampling());
    }

    #[test]
    fn a_snapshot_without_a_gpu_value_adds_to_the_other_histories_only() {
        let (shared, _) = shared();
        shared.store(Snapshot {
            cpu_percent: 10.0,
            ..Snapshot::default()
        });
        assert!(shared.history(Metric::Gpu, 10).is_empty());
        assert_eq!(shared.history(Metric::Cpu, 10), [10.0]);
        assert_eq!(shared.history(Metric::Memory, 10), [0.0], "no total: 0 %");
    }

    #[test]
    fn a_snapshot_never_shows_more_memory_used_than_there_is() {
        let sample = SystemSample {
            memory_used: 10,
            memory_total: 8,
            swap: None,
            gpu_percent: Some(140.0),
            ..SystemSample::default()
        };
        let snapshot = snapshot_of(CpuTicks::default(), &sample, Vec::new());
        assert_eq!((snapshot.memory_used, snapshot.swap_total), (8, 0));
        assert_eq!(snapshot.gpu_percent, Some(100.0));
    }
}
