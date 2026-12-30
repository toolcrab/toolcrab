//! The processes logic: a sampler thread that reads the current user's processes and listening
//! ports only while someone watches, and the safe stop. Must not import gpui.

pub mod list;
pub mod stop;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use toolcrab_core::fault::Fault;
use toolcrab_core::lease::{Lease, SamplerThread, Warmup, stale};
use toolcrab_platform::{AppGroup, ForceNeeded, ListeningPort, Pid, ProcessSample, StopMode};

use list::{Port, Process, cpu_percent, merge_ports};
use stop::{Me, Reason, Stopper, Target, may_stop};

/// The lists are read this often while someone watches.
pub const EVERY: Duration = Duration::from_secs(2);
/// A watcher's renewal keeps the sampler going this long.
pub const LEASE: Duration = Duration::from_secs(6);
/// Between the two readings of a one-off sample (no lease running), for the CPU share.
const ONE_OFF_GAP: Duration = Duration::from_millis(100);
/// At most this many parents are followed for [`Me::ancestors`].
const MAX_ANCESTORS: usize = 32;

/// Where the processes come from (the system, or a fake in tests).
pub trait Source: Send + Sync {
    /// The current user's processes.
    fn processes(&self) -> Vec<ProcessSample>;
    /// One process of any user.
    fn process(&self, pid: Pid) -> Option<ProcessSample>;
    fn sockets(&self, pid: Pid) -> Vec<ListeningPort>;
    fn working_dir(&self, pid: Pid) -> Option<String>;
    /// The app process `pid` running `path` belongs to.
    fn app_group(&self, pid: Pid, path: Option<&str>) -> Option<AppGroup>;
    fn stop(&self, pid: Pid, mode: StopMode) -> Result<()>;
    /// This app's pid and user id.
    fn me(&self) -> (i32, u32);
    /// The process names the session needs ([`Me::protected`]).
    fn protected(&self) -> &'static [&'static str];
}

pub struct SystemSource;

impl Source for SystemSource {
    fn processes(&self) -> Vec<ProcessSample> {
        toolcrab_platform::user_processes()
    }

    fn process(&self, pid: Pid) -> Option<ProcessSample> {
        toolcrab_platform::process_info(pid)
    }

    fn sockets(&self, pid: Pid) -> Vec<ListeningPort> {
        toolcrab_platform::listening_ports(pid)
    }

    fn working_dir(&self, pid: Pid) -> Option<String> {
        toolcrab_platform::working_dir(pid)
    }

    fn app_group(&self, pid: Pid, path: Option<&str>) -> Option<AppGroup> {
        toolcrab_platform::app_group_of(pid, path)
    }

    fn stop(&self, pid: Pid, mode: StopMode) -> Result<()> {
        toolcrab_platform::stop_process(pid, mode)
    }

    fn me(&self) -> (i32, u32) {
        (std::process::id() as i32, toolcrab_platform::current_uid())
    }

    fn protected(&self) -> &'static [&'static str] {
        toolcrab_platform::os_words().session_critical
    }
}

/// One reading of the lists.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    /// In no particular order.
    pub processes: Vec<Process>,
    /// By port, then pid.
    pub ports: Vec<Port>,
}

/// The CPU time of each process run at the last reading, and when it was taken.
#[derive(Debug, Clone, Default)]
struct CpuTimes {
    at: Option<Instant>,
    times: HashMap<(i32, i64), u64>,
}

pub type OnChange = Arc<dyn Fn() + Send + Sync>;

/// The app of each process run seen at the last reading, with the path it was found for.
type Apps = HashMap<(i32, i64), (Option<String>, Option<AppGroup>)>;

/// When the snapshot was read, and whether its CPU shares span at most two sampler rounds.
#[derive(Debug, Clone, Copy)]
struct Taken {
    at: Instant,
    cpu: bool,
}

#[derive(Default)]
struct State {
    snapshot: Option<Snapshot>,
    taken: Option<Taken>,
    cpu: CpuTimes,
    apps: Apps,
}

/// What the sampler, the UI and the commands share; lives as long as the feature.
pub struct Shared {
    state: Mutex<State>,
    lease: Arc<Lease>,
    source: Box<dyn Source>,
    warmup: Warmup,
    /// [`Me::ancestors`], once they were read.
    ancestors: Mutex<Option<Vec<(i32, i64)>>>,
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
            ancestors: Mutex::new(None),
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

    /// Asks for samples for [`LEASE`] from now and wakes the sampler.
    pub fn keep_sampling(&self) {
        self.lease.renew();
    }

    pub fn is_sampling(&self) -> bool {
        self.lease.is_active()
    }

    /// Whether a snapshot was taken, without copying it.
    pub fn has_snapshot(&self) -> bool {
        lock(&self.state).snapshot.is_some()
    }

    pub fn snapshot(&self) -> Option<Snapshot> {
        lock(&self.state).snapshot.clone()
    }

    /// Whether a command can answer with the stored snapshot instead of reading: the sampler runs,
    /// or the snapshot is fresh ([`toolcrab_core::lease::FRESH`]) and has CPU shares when `cpu`
    /// wants them.
    pub fn is_ready(&self, cpu: bool) -> bool {
        let sampling = self.is_sampling();
        let state = lock(&self.state);
        state.snapshot.is_some()
            && (sampling
                || state.taken.is_some_and(|taken| {
                    (taken.cpu || !cpu) && !stale(Some(taken.at), Instant::now())
                }))
    }

    /// The snapshot of the running sampler, or a fresh one read now on the caller's thread (two
    /// readings [`ONE_OFF_GAP`] apart when `cpu` is wanted).
    pub fn current(&self, cpu: bool) -> Snapshot {
        if self.is_sampling()
            && let Some(snapshot) = self.snapshot()
        {
            return snapshot;
        }
        self.read_now(cpu)
    }

    /// Like [`Shared::current`], but also takes a snapshot fresh enough to answer a list
    /// ([`Shared::is_ready`]).
    pub fn recent(&self, cpu: bool) -> Snapshot {
        if self.is_ready(cpu)
            && let Some(snapshot) = self.snapshot()
        {
            return snapshot;
        }
        self.read_now(cpu)
    }

    /// For a worker before a command: reads unless a snapshot is ready, one warm-up at a time.
    pub fn warm(&self, cpu: bool) {
        self.warmup
            .run(|| !self.is_ready(cpu), || drop(self.read_now(cpu)));
    }

    /// Decision record: `docs/adr/0090-process-lists-and-stop.md`.
    fn read_now(&self, cpu: bool) -> Snapshot {
        if !cpu {
            return self.read();
        }
        let (_, first) = self.read_after(CpuTimes::default());
        thread::sleep(ONE_OFF_GAP);
        self.read_after(first).0
    }

    /// Reads the lists after the stored times, stores them and returns them.
    fn read(&self) -> Snapshot {
        let previous = std::mem::take(&mut lock(&self.state).cpu);
        self.read_after(previous).0
    }

    /// Reads the lists, with each CPU share measured against `previous`; stores the lists and
    /// the new times, and returns both.
    fn read_after(&self, previous: CpuTimes) -> (Snapshot, CpuTimes) {
        let samples = self.source.processes();
        let now = Instant::now();
        let elapsed = previous
            .at
            .map_or(Duration::ZERO, |at| now.duration_since(at));
        let mut times = HashMap::new();
        let known = std::mem::take(&mut lock(&self.state).apps);
        let mut apps: Apps = HashMap::new();
        let processes: Vec<Process> = samples
            .iter()
            .filter_map(|sample| {
                let pid = i32::try_from(sample.pid).ok()?;
                let key = (pid, sample.started_us);
                if let Some(ns) = sample.cpu_ns {
                    times.insert(key, ns);
                }
                let app = match known.get(&key) {
                    Some((path, app)) if *path == sample.path => app.clone(),
                    _ => self.source.app_group(sample.pid, sample.path.as_deref()),
                };
                apps.insert(key, (sample.path.clone(), app.clone()));
                Some(Process {
                    pid,
                    ppid: i32::try_from(sample.ppid).ok()?,
                    name: sample.name.clone(),
                    path: sample.path.clone(),
                    started_us: sample.started_us,
                    cpu_percent: cpu_percent(
                        previous.times.get(&key).copied(),
                        sample.cpu_ns,
                        elapsed,
                    ),
                    resident: sample.resident,
                    app,
                })
            })
            .collect();
        let sockets: Vec<ListeningPort> = samples
            .iter()
            .flat_map(|sample| self.source.sockets(sample.pid))
            .collect();
        let mut cwd: HashMap<i32, Option<String>> = HashMap::new();
        let ports = merge_ports(&sockets)
            .into_iter()
            .filter_map(|(port, pid, addresses)| {
                let process = processes.iter().find(|process| process.pid == pid)?;
                Some(Port {
                    port,
                    addresses,
                    pid,
                    name: process.name.clone(),
                    started_us: process.started_us,
                    cwd: cwd
                        .entry(pid)
                        .or_insert_with(|| self.working_dir(pid))
                        .clone(),
                })
            })
            .collect();
        let snapshot = Snapshot { processes, ports };
        let taken = Taken {
            at: now,
            cpu: previous.at.is_some() && elapsed <= EVERY * 2,
        };
        let cpu = CpuTimes {
            at: Some(now),
            times,
        };
        {
            let mut state = lock(&self.state);
            state.cpu = cpu.clone();
            state.snapshot = Some(snapshot.clone());
            state.taken = Some(taken);
            state.apps = apps;
        }
        self.notify();
        (snapshot, cpu)
    }

    /// This app, with the processes that started it: read once, and again while the read fails.
    pub fn me(&self) -> Me {
        let (pid, uid) = self.source.me();
        let mut ancestors = lock(&self.ancestors);
        if ancestors.is_none() {
            *ancestors = self.read_ancestors(pid);
        }
        Me {
            pid,
            uid,
            ancestors: ancestors.clone(),
            protected: self.source.protected(),
        }
    }

    /// The pid and the start time of each process in the chain that started `pid`, the nearest
    /// first; `None` when a read failed.
    fn read_ancestors(&self, pid: i32) -> Option<Vec<(i32, i64)>> {
        let mut ancestors: Vec<(i32, i64)> = Vec::new();
        let mut current = self.process(pid)?;
        while ancestors.len() < MAX_ANCESTORS {
            let Ok(parent) = i32::try_from(current.ppid) else {
                break;
            };
            if parent <= 1 || ancestors.iter().any(|(known, _)| *known == parent) {
                break;
            }
            let process = match self.process(parent) {
                Some(process) => process,
                None => match self.read_parent_again(pid, &current)? {
                    Some(process) => process,
                    None => break,
                },
            };
            ancestors.push((parent, process.started_us));
            current = process;
        }
        Some(ancestors)
    }

    /// The parent of `child` after one failed read of it, read once more and then looked up in
    /// the user's list. `Some(None)` when it is in neither: it has exited (Windows keeps its
    /// pid in the child) or is another user's and hidden. `None` when that cannot be told: the
    /// child cannot be read or has a new parent, or the list lacks even `own_pid`.
    fn read_parent_again(
        &self,
        own_pid: i32,
        child: &ProcessSample,
    ) -> Option<Option<ProcessSample>> {
        if self.source.process(child.pid)?.ppid != child.ppid {
            return None;
        }
        if let Some(parent) = self.source.process(child.ppid) {
            return Some(Some(parent));
        }
        let listed = self.source.processes();
        let find = |pid: Pid| listed.iter().find(|process| process.pid == pid);
        find(Pid::try_from(own_pid).ok()?)?;
        Some(find(child.ppid).cloned())
    }

    /// Why a row's Stop would be refused (the rows hold the current user's processes only). `None`
    /// also while the parents cannot be read; [`Stopper::stop`] refuses then.
    pub fn refusal(&self, pid: i32, started_us: i64, name: &str) -> Option<Reason> {
        let me = self.me();
        may_stop(
            &Target {
                pid,
                started_us,
                uid: me.uid,
                name: name.into(),
            },
            &me,
        )
        .err()
    }

    /// Whether `pid` listens on TCP `port` now (read from the system, not the snapshot).
    pub fn listens(&self, pid: i32, port: u16) -> bool {
        Pid::try_from(pid).is_ok_and(|pid| {
            self.source
                .sockets(pid)
                .iter()
                .any(|socket| socket.port == port)
        })
    }

    fn process(&self, pid: i32) -> Option<ProcessSample> {
        self.source.process(Pid::try_from(pid).ok()?)
    }

    fn working_dir(&self, pid: i32) -> Option<String> {
        self.source.working_dir(Pid::try_from(pid).ok()?)
    }

    /// The sampler loop: sleeps without a lease; with one, reads every [`EVERY`], the second time
    /// sooner.
    fn run(&self) {
        while self
            .lease
            .wait_for_lease(|| lock(&self.state).cpu = CpuTimes::default())
        {
            let first = lock(&self.state).cpu.at.is_none();
            self.read();
            if !self
                .lease
                .pause(if first { ONE_OFF_GAP * 5 } else { EVERY })
            {
                return;
            }
        }
    }
}

impl Stopper for Shared {
    fn stop(&self, pid: i32, started_us: Option<i64>, force: bool) -> Result<String, Reason> {
        let process = self.process(pid).ok_or(Reason::Ended)?;
        if started_us.is_some_and(|started| started != process.started_us) {
            return Err(Reason::Ended);
        }
        let me = self.me();
        may_stop(
            &Target {
                pid,
                started_us: process.started_us,
                uid: process.uid,
                name: process.name.clone(),
            },
            &me,
        )?;
        if me.ancestors.is_none() {
            log::warn!("process {pid}: {}", Reason::ParentsUnknown);
            return Err(Reason::ParentsUnknown);
        }
        let mode = if force {
            StopMode::Force
        } else {
            StopMode::AskToClose
        };
        self.source.stop(process.pid, mode).map_err(|error| {
            match error.downcast_ref::<ForceNeeded>() {
                Some(_) => Reason::ForceNeeded,
                None if !self.alive(pid, process.started_us) => Reason::Ended,
                None => {
                    let failed = Reason::Failed(Fault::of(&error));
                    log::warn!("process {pid} ({mode:?}): {failed}");
                    failed
                }
            }
        })?;
        Ok(process.name)
    }

    fn alive(&self, pid: i32, started_us: i64) -> bool {
        self.process(pid)
            .is_some_and(|process| process.started_us == started_us)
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
        let thread = SamplerThread::spawn("toolcrab-processes", shared.lease.clone(), move || {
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
            state.cpu = CpuTimes::default();
        }
        self.shared.lease.end();
        self.shared.notify();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A made-up system: processes with CPU times that grow by `step` ns per reading,
    /// sockets per pid, and a signal log instead of signals.
    pub(crate) struct FakeSource {
        pub processes: Mutex<Vec<ProcessSample>>,
        pub sockets: Mutex<Vec<ListeningPort>>,
        pub signals: Mutex<Vec<(Pid, StopMode)>>,
        /// The error a polite stop gets instead of being sent.
        pub polite_error: Mutex<Option<fn() -> anyhow::Error>>,
        pub reads: AtomicUsize,
        pub app_lookups: AtomicUsize,
        /// How often one process was asked for.
        pub process_reads: AtomicUsize,
        /// The answers the next asks for one process get, before `processes` answers again.
        pub next_reads: Mutex<VecDeque<Option<ProcessSample>>>,
        pub step: u64,
    }

    pub(crate) const ME: i32 = 500;
    pub(crate) const UID: u32 = 501;

    pub(crate) fn sample(pid: i32, ppid: i32, name: &str, cpu_ns: u64) -> ProcessSample {
        ProcessSample {
            pid: Pid::try_from(pid).unwrap(),
            ppid: Pid::try_from(ppid).unwrap(),
            uid: UID,
            name: name.into(),
            path: Some(format!("/usr/local/bin/{name}")),
            started_us: 1_000 + i64::from(pid),
            cpu_ns: Some(cpu_ns),
            resident: 1_000 * pid as u64,
        }
    }

    impl FakeSource {
        pub(crate) fn new() -> Self {
            Self {
                processes: Mutex::new(vec![
                    sample(ME, 400, "toolcrab", 0),
                    sample(400, 1, "zsh", 0),
                    sample(11, 1, "node", 0),
                    sample(12, 1, "node", 0),
                    sample(13, 1, "Finder", 0),
                ]),
                sockets: Mutex::new(vec![
                    ListeningPort {
                        port: 3000,
                        address: "127.0.0.1".into(),
                        pid: Pid(11),
                    },
                    ListeningPort {
                        port: 3000,
                        address: "::1".into(),
                        pid: Pid(11),
                    },
                    ListeningPort {
                        port: 8080,
                        address: "*".into(),
                        pid: Pid(12),
                    },
                ]),
                signals: Mutex::new(Vec::new()),
                polite_error: Mutex::new(None),
                reads: AtomicUsize::new(0),
                app_lookups: AtomicUsize::new(0),
                process_reads: AtomicUsize::new(0),
                next_reads: Mutex::default(),
                step: 50_000_000,
            }
        }
    }

    impl Source for Arc<FakeSource> {
        fn processes(&self) -> Vec<ProcessSample> {
            let reads = self.reads.fetch_add(1, Ordering::SeqCst) as u64;
            lock(&self.processes)
                .iter()
                .map(|process| ProcessSample {
                    cpu_ns: process.cpu_ns.map(|ns| ns + reads * self.step),
                    ..process.clone()
                })
                .collect()
        }

        fn process(&self, pid: Pid) -> Option<ProcessSample> {
            self.process_reads.fetch_add(1, Ordering::SeqCst);
            if let Some(answer) = lock(&self.next_reads).pop_front() {
                return answer;
            }
            if pid == Pid(1) {
                return Some(ProcessSample {
                    uid: 0,
                    ..sample(1, 0, "launchd", 0)
                });
            }
            lock(&self.processes)
                .iter()
                .find(|process| process.pid == pid)
                .cloned()
        }

        fn sockets(&self, pid: Pid) -> Vec<ListeningPort> {
            lock(&self.sockets)
                .iter()
                .filter(|socket| socket.pid == pid)
                .cloned()
                .collect()
        }

        fn working_dir(&self, pid: Pid) -> Option<String> {
            (pid == Pid(11)).then(|| "/work/shop".to_string())
        }

        fn app_group(&self, _pid: Pid, path: Option<&str>) -> Option<AppGroup> {
            self.app_lookups.fetch_add(1, Ordering::SeqCst);
            toolcrab_platform::macos_app_group(path?)
        }

        fn stop(&self, pid: Pid, mode: StopMode) -> Result<()> {
            if let (StopMode::AskToClose, Some(error)) = (mode, *lock(&self.polite_error)) {
                return Err(error());
            }
            lock(&self.signals).push((pid, mode));
            Ok(())
        }

        fn me(&self) -> (i32, u32) {
            (ME, UID)
        }

        fn protected(&self) -> &'static [&'static str] {
            toolcrab_platform::os_words::MACOS.session_critical
        }
    }

    /// Reads once and keeps that snapshot as the sampler's for an hour, with no sampler thread:
    /// later changes to the source leave it stale.
    pub(crate) fn freeze(shared: &Shared) -> Snapshot {
        let snapshot = shared.read();
        shared.lease.hold_for(Duration::from_secs(3600));
        snapshot
    }

    /// `FakeSource`, clearing the shared CPU times at its second reading, as the sampler does
    /// when it wakes without a lease.
    struct Clearing {
        inner: Arc<FakeSource>,
        shared: Mutex<std::sync::Weak<Shared>>,
        reads: AtomicUsize,
    }

    impl Source for Arc<Clearing> {
        fn processes(&self) -> Vec<ProcessSample> {
            if self.reads.fetch_add(1, Ordering::SeqCst) == 1
                && let Some(shared) = lock(&self.shared).upgrade()
            {
                lock(&shared.state).cpu = CpuTimes::default();
            }
            self.inner.processes()
        }
        fn process(&self, pid: Pid) -> Option<ProcessSample> {
            self.inner.process(pid)
        }
        fn sockets(&self, pid: Pid) -> Vec<ListeningPort> {
            self.inner.sockets(pid)
        }
        fn working_dir(&self, pid: Pid) -> Option<String> {
            self.inner.working_dir(pid)
        }
        fn app_group(&self, pid: Pid, path: Option<&str>) -> Option<AppGroup> {
            self.inner.app_group(pid, path)
        }
        fn stop(&self, pid: Pid, mode: StopMode) -> Result<()> {
            self.inner.stop(pid, mode)
        }
        fn me(&self) -> (i32, u32) {
            self.inner.me()
        }
        fn protected(&self) -> &'static [&'static str] {
            self.inner.protected()
        }
    }

    #[test]
    fn a_one_off_cpu_reading_keeps_its_share_when_the_sampler_clears_the_times_in_between() {
        let source = Arc::new(Clearing {
            inner: Arc::new(FakeSource::new()),
            shared: Mutex::new(std::sync::Weak::new()),
            reads: AtomicUsize::new(0),
        });
        let shared = Arc::new(Shared::new(Box::new(source.clone())));
        *lock(&source.shared) = Arc::downgrade(&shared);
        let snapshot = shared.current(true);
        assert_eq!(source.reads.load(Ordering::SeqCst), 2, "two readings");
        assert!(
            snapshot
                .processes
                .iter()
                .all(|process| process.cpu_percent.is_some()),
            "{:?}",
            snapshot.processes
        );
    }

    pub(crate) fn shared() -> (Arc<Shared>, Arc<FakeSource>) {
        let source = Arc::new(FakeSource::new());
        (Arc::new(Shared::new(Box::new(source.clone()))), source)
    }

    #[test]
    fn a_process_app_is_looked_up_once_per_run_and_again_after_an_exec() {
        let (shared, source) = shared();
        let lookups = || source.app_lookups.load(Ordering::SeqCst);
        let app = "/Applications/Editor.app/Contents/MacOS/Editor";
        lock(&source.processes)[2].path = Some(app.into());
        let first = shared.read();
        assert_eq!(lookups(), 5, "every process once");
        let editor = first.processes.iter().find(|p| p.pid == 11).unwrap();
        assert_eq!(editor.app.as_ref().map(|g| g.name.as_str()), Some("Editor"));
        shared.read();
        assert_eq!(lookups(), 5, "the same runs: no new lookup");
        {
            let mut processes = lock(&source.processes);
            processes[2].path = Some("/usr/local/bin/node".into());
            processes.push(sample(14, 1, "new", 0));
            processes.retain(|process| process.pid != Pid(12));
        }
        let later = shared.read();
        assert_eq!(
            lookups(),
            7,
            "the process that ran another program, and the new one"
        );
        assert!(later.processes.iter().all(|process| process.app.is_none()));
        lock(&source.processes)[3].started_us += 1;
        shared.read();
        assert_eq!(lookups(), 8, "a reused pid is a new run");
    }

    fn wait_for(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_first_reading_has_no_cpu_and_the_second_has_it() {
        let (shared, _) = shared();
        let first = shared.read();
        assert!(
            first
                .processes
                .iter()
                .all(|process| process.cpu_percent.is_none())
        );
        thread::sleep(Duration::from_millis(20));
        let second = shared.read();
        let cpu = second.processes[0].cpu_percent.unwrap();
        assert!(cpu > 0.0 && cpu <= 250.0, "{cpu}");
    }

    #[test]
    fn a_process_gone_between_readings_drops_out_and_a_new_one_starts_without_cpu() {
        let (shared, source) = shared();
        shared.read();
        {
            let mut processes = lock(&source.processes);
            processes.retain(|process| process.pid != Pid(12));
            processes
                .iter_mut()
                .find(|process| process.pid == Pid(11))
                .unwrap()
                .started_us = 99;
        }
        thread::sleep(Duration::from_millis(5));
        let snapshot = shared.read();
        assert!(!snapshot.processes.iter().any(|process| process.pid == 12));
        let reused = snapshot
            .processes
            .iter()
            .find(|process| process.pid == 11)
            .unwrap();
        assert_eq!(reused.cpu_percent, None, "another run of pid 11");
        let zsh = snapshot
            .processes
            .iter()
            .find(|process| process.pid == 400)
            .unwrap();
        assert!(zsh.cpu_percent.is_some());
        assert!(
            !snapshot.ports.iter().any(|port| port.pid == 12),
            "its port went with it"
        );
    }

    #[test]
    fn ports_carry_the_process_and_its_folder() {
        let (shared, _) = shared();
        let ports = shared.read().ports;
        assert_eq!(ports.len(), 2);
        assert_eq!(
            (ports[0].port, ports[0].name.as_str(), ports[0].folder()),
            (3000, "node", Some("shop"))
        );
        assert_eq!(ports[0].addresses, ["127.0.0.1", "::1"]);
        assert_eq!((ports[1].port, ports[1].folder()), (8080, None));
    }

    #[test]
    fn me_knows_its_parents_up_to_launchd() {
        let (shared, _) = shared();
        let me = shared.me();
        assert_eq!(
            (me.pid, me.uid, me.ancestors),
            (ME, UID, Some(vec![(400, 1_400)]))
        );
        assert_eq!(shared.refusal(400, 1_400, "zsh"), Some(Reason::OurParent));
        assert_eq!(shared.refusal(400, 1_401, "zsh"), None, "another run");
        assert_eq!(
            shared.refusal(13, 1_013, "Finder"),
            Some(Reason::Protected("Finder".into()))
        );
        assert_eq!(shared.refusal(11, 1_011, "node"), None);
    }

    #[test]
    fn stop_rereads_the_process_and_refuses_a_reused_pid() {
        let (shared, source) = shared();
        assert_eq!(shared.stop(11, Some(1_011), false), Ok("node".into()));
        assert_eq!(
            shared.stop(12, None, true),
            Ok("node".into()),
            "no row: whatever runs now"
        );
        assert_eq!(
            shared.stop(11, Some(1_012), false),
            Err(Reason::Ended),
            "start time differs"
        );
        assert_eq!(
            shared.stop(77, None, false),
            Err(Reason::Ended),
            "no such pid"
        );
        assert_eq!(shared.stop(1, None, false), Err(Reason::System(1)));
        assert_eq!(shared.stop(ME, None, false), Err(Reason::Ourselves));
        assert_eq!(
            *lock(&source.signals),
            [(Pid(11), StopMode::AskToClose), (Pid(12), StopMode::Force)]
        );
        assert!(shared.alive(11, 1_011));
        assert!(!shared.alive(11, 1_012));
        assert!(!shared.alive(77, 0));
    }

    #[test]
    fn a_polite_stop_that_cannot_be_sent_asks_for_force_and_other_errors_fail() {
        let (shared, source) = shared();
        *lock(&source.polite_error) = Some(|| anyhow::Error::new(ForceNeeded));
        assert_eq!(
            shared.stop(11, Some(1_011), false),
            Err(Reason::ForceNeeded)
        );
        *lock(&source.polite_error) =
            Some(|| anyhow::Error::new(ForceNeeded).context("posting WM_CLOSE"));
        assert_eq!(
            shared.stop(11, Some(1_011), false),
            Err(Reason::ForceNeeded),
            "behind a context too"
        );
        *lock(&source.polite_error) = Some(|| anyhow::anyhow!("Access is denied."));
        assert_eq!(
            shared.stop(11, Some(1_011), false),
            Err(Reason::Failed(Fault::other("Access is denied.")))
        );
        assert!(lock(&source.signals).is_empty());
        assert_eq!(shared.stop(11, Some(1_011), true), Ok("node".into()));
        assert_eq!(*lock(&source.signals), [(Pid(11), StopMode::Force)]);
        assert_eq!(
            Reason::ForceNeeded.to_string(),
            "the process was not stopped: it has no window to close; stop it with force"
        );
    }

    /// The lines this thread logs about the process `pid` while `act` runs.
    fn logged_about(pid: i32, act: impl FnOnce()) -> Vec<String> {
        use toolcrab_core::testing::{capture_logs, logged_here};
        capture_logs();
        let before = logged_here().len();
        act();
        logged_here()
            .into_iter()
            .skip(before)
            .filter(|line| line.contains(&format!("process {pid}")))
            .collect()
    }

    #[test]
    fn a_refused_stop_keeps_its_cause_and_its_raw_detail_goes_to_agents_and_the_log() {
        use toolcrab_core::fault::Cause;
        let (shared, source) = shared();
        *lock(&source.polite_error) = Some(|| {
            let error = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied");
            anyhow::Error::from(error).context("kill")
        });
        let lines = logged_about(11, || {
            let refused = shared.stop(11, Some(1_011), false).unwrap_err();
            let Reason::Failed(fault) = &refused else {
                panic!("{refused:?}");
            };
            assert_eq!(fault.cause, Cause::NoPermission);
            assert_eq!(
                refused.to_string(),
                "the process was not stopped: kill: denied"
            );
        });
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("kill: denied"), "{lines:?}");
    }

    #[test]
    fn unknown_parents_are_logged_once_per_stop_and_an_ordinary_refusal_is_not() {
        let (shared, source) = shared();
        let own = lock(&source.processes).remove(0);
        let lines = logged_about(11, || {
            assert_eq!(shared.stop(11, None, false), Err(Reason::ParentsUnknown));
        });
        assert_eq!(lines.len(), 1, "{lines:?}");
        lock(&source.processes).push(own);
        let lines = logged_about(400, || {
            assert_eq!(shared.stop(400, None, false), Err(Reason::OurParent));
        });
        assert!(lines.is_empty(), "{lines:?}");
    }

    #[test]
    fn a_process_that_ends_before_the_stop_reaches_it_has_ended() {
        let (shared, source) = shared();
        shared.me();
        let running = sample(11, 1, "node", 0);
        let next_run = ProcessSample {
            started_us: running.started_us + 1,
            ..running.clone()
        };
        let no_such_process: fn() -> anyhow::Error = || std::io::Error::from_raw_os_error(3).into();
        let denied: fn() -> anyhow::Error =
            || std::io::Error::from(std::io::ErrorKind::PermissionDenied).into();
        for error in [no_such_process, denied] {
            *lock(&source.polite_error) = Some(error);
            for now in [None, Some(next_run.clone())] {
                *lock(&source.next_reads) = [Some(running.clone()), now].into();
                let lines = logged_about(11, || {
                    assert_eq!(shared.stop(11, Some(1_011), false), Err(Reason::Ended));
                });
                assert!(lines.is_empty(), "no failure: {lines:?}");
                assert!(lock(&source.next_reads).is_empty());
            }
            let still_there = shared.stop(11, Some(1_011), false);
            assert!(
                matches!(still_there, Err(Reason::Failed(_))),
                "{still_there:?}"
            );
        }
        assert!(lock(&source.signals).is_empty());
    }

    #[test]
    fn pids_up_to_i32_max_reach_the_model_and_bigger_ones_drop_out() {
        let (shared, source) = shared();
        for (pid, ppid) in [
            (i32::MAX as u32, 1),
            (i32::MAX as u32 + 1, 1),
            (70, u32::MAX),
        ] {
            lock(&source.processes).push(ProcessSample {
                pid: Pid(pid),
                ppid: Pid(ppid),
                ..sample(70, 1, "big", 0)
            });
            lock(&source.sockets).push(ListeningPort {
                port: 9000,
                address: "*".into(),
                pid: Pid(pid),
            });
        }
        let snapshot = shared.read();
        let pids = |port: Option<u16>| -> Vec<i32> {
            let mut pids: Vec<i32> = match port {
                None => snapshot.processes.iter().map(|p| p.pid).collect(),
                Some(port) => (snapshot.ports.iter())
                    .filter(|p| p.port == port)
                    .map(|p| p.pid)
                    .collect(),
            };
            pids.sort_unstable();
            pids
        };
        assert_eq!(pids(None), [11, 12, 13, 400, ME, i32::MAX]);
        assert_eq!(pids(Some(9000)), [i32::MAX]);
        assert_eq!(shared.stop(i32::MAX, None, true), Ok("big".into()));
        assert_eq!(
            *lock(&source.signals),
            [(Pid(i32::MAX as u32), StopMode::Force)]
        );
    }

    #[test]
    fn another_users_process_is_never_signalled() {
        let (shared, source) = shared();
        lock(&source.processes).push(ProcessSample {
            uid: 0,
            ..sample(60, 1, "node", 0)
        });
        assert_eq!(shared.stop(60, None, true), Err(Reason::NotYours));
        assert!(lock(&source.signals).is_empty());
    }

    #[test]
    fn without_a_lease_the_sampler_reads_nothing_and_with_one_it_reads() {
        let (shared, source) = shared();
        let sampler = Sampler::start(shared.clone()).unwrap();
        thread::sleep(Duration::from_millis(50));
        assert_eq!(source.reads.load(Ordering::SeqCst), 0);
        shared.keep_sampling();
        wait_for("a CPU share", || {
            shared
                .snapshot()
                .is_some_and(|snapshot| snapshot.processes[0].cpu_percent.is_some())
        });
        let started = Instant::now();
        drop(sampler);
        assert!(started.elapsed() < EVERY, "no wait for the next round");
        assert!(shared.snapshot().is_none());
        assert!(!shared.is_sampling());
    }

    #[test]
    fn a_one_off_read_with_cpu_reads_twice() {
        let (shared, source) = shared();
        let snapshot = shared.current(true);
        assert_eq!(source.reads.load(Ordering::SeqCst), 2);
        assert!(
            snapshot
                .processes
                .iter()
                .all(|process| process.cpu_percent.is_some())
        );
        shared.current(false);
        assert_eq!(
            source.reads.load(Ordering::SeqCst),
            3,
            "a stop reads the lists as they are now"
        );
    }

    #[test]
    fn a_list_takes_a_fresh_reading_and_reads_again_once_it_is_stale() {
        let (shared, source) = shared();
        let snapshot = shared.recent(true);
        assert_eq!(source.reads.load(Ordering::SeqCst), 2);
        assert_eq!(shared.recent(false), snapshot, "fresh: no new reading");
        assert_eq!(shared.recent(true), snapshot);
        assert_eq!(source.reads.load(Ordering::SeqCst), 2);
        age(
            &shared,
            toolcrab_core::lease::FRESH + Duration::from_millis(1),
        );
        shared.recent(false);
        assert_eq!(source.reads.load(Ordering::SeqCst), 3, "stale: read again");
    }

    /// Makes the stored snapshot `by` older.
    pub(crate) fn age(shared: &Shared, by: Duration) {
        if let Some(taken) = lock(&shared.state).taken.as_mut() {
            taken.at = taken.at.checked_sub(by).unwrap();
        }
    }

    #[test]
    fn a_snapshot_has_cpu_shares_only_after_a_recent_reading() {
        let (shared, source) = shared();
        shared.recent(false);
        assert!(shared.is_ready(false));
        assert!(!shared.is_ready(true), "the first reading has no CPU share");
        shared.recent(true);
        assert_eq!(source.reads.load(Ordering::SeqCst), 3);
        assert!(shared.is_ready(true));
        age(&shared, toolcrab_core::lease::FRESH * 2);
        assert!(!shared.is_ready(false) && !shared.is_ready(true), "stale");

        let (shared, _) = super::tests::shared();
        shared.recent(false);
        lock(&shared.state).cpu.at = Instant::now().checked_sub(EVERY * 3);
        shared.read();
        assert!(
            !shared.is_ready(true),
            "a share over a long gap is not a reading of now"
        );
        assert!(shared.is_ready(false));
    }

    #[test]
    fn a_share_measured_over_at_most_two_rounds_is_a_reading_of_now() {
        let ready_after = |gap: Duration| {
            let (shared, _) = super::tests::shared();
            shared.read();
            lock(&shared.state).cpu.at = Some(Instant::now().checked_sub(gap).unwrap());
            shared.read();
            shared.is_ready(true)
        };
        assert!(ready_after(EVERY), "one round");
        assert!(ready_after(EVERY + EVERY / 2), "one round, read late");
        assert!(!ready_after(EVERY * 2), "a little over two rounds by now");
    }

    #[test]
    fn has_snapshot_follows_the_first_reading_and_the_end_of_the_sampler() {
        let (shared, _) = shared();
        assert!(!shared.has_snapshot());
        let sampler = Sampler::start(shared.clone()).unwrap();
        shared.read();
        assert!(shared.has_snapshot());
        drop(sampler);
        assert!(!shared.has_snapshot());
    }

    #[test]
    fn every_reading_and_the_end_of_the_sampler_tell_the_listener() {
        let (shared, _) = shared();
        shared.read();
        let changes = Arc::new(AtomicUsize::new(0));
        let counter = changes.clone();
        shared.set_on_change(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        let told = || changes.load(Ordering::SeqCst);
        assert_eq!(told(), 0, "nothing new since it was set");
        shared.read();
        assert_eq!(told(), 1);
        shared.current(true);
        assert_eq!(told(), 3, "both readings");
        shared.recent(true);
        assert_eq!(told(), 3, "a stored snapshot is no change");
        drop(Sampler::start(shared.clone()).unwrap());
        assert_eq!(told(), 4, "the lists are gone");
    }

    #[test]
    fn the_first_cpu_share_waits_for_a_gap_long_enough_to_measure() {
        let (shared, _) = shared();
        let times = Arc::new(Mutex::new(Vec::new()));
        let log = times.clone();
        shared.set_on_change(Arc::new(move || lock(&log).push(Instant::now())));
        let sampler = Sampler::start(shared.clone()).unwrap();
        shared.keep_sampling();
        wait_for("two readings", || lock(&times).len() >= 2);
        drop(sampler);
        let times = lock(&times);
        let gap = times[1].duration_since(times[0]);
        assert!(gap >= Duration::from_millis(400), "{gap:?}");
    }

    /// Toolcrab (`ME`) started by pid 400, itself started by pid 300.
    fn with_a_grandparent() -> (Arc<Shared>, Arc<FakeSource>) {
        let (shared, source) = shared();
        lock(&source.processes)[1].ppid = Pid(300);
        lock(&source.processes).push(sample(300, 1, "Terminal", 0));
        (shared, source)
    }

    /// Another run of `pid`, started at `started_us`.
    fn reuse(source: &FakeSource, pid: u32, started_us: i64) {
        lock(&source.processes)
            .iter_mut()
            .find(|process| process.pid == Pid(pid))
            .unwrap()
            .started_us = started_us;
    }

    fn exit(source: &FakeSource, pid: u32) {
        lock(&source.processes).retain(|process| process.pid != Pid(pid));
    }

    #[test]
    fn a_process_that_got_the_pid_of_a_parent_can_be_stopped() {
        let (shared, source) = with_a_grandparent();
        for pid in [400, 300] {
            assert_eq!(shared.stop(pid, None, true), Err(Reason::OurParent));
        }
        assert!(lock(&source.signals).is_empty());

        reuse(&source, 300, 1_301);
        assert_eq!(
            shared.stop(300, Some(1_301), false),
            Ok("Terminal".into()),
            "started a microsecond later"
        );
        assert_eq!(
            shared.stop(400, Some(1_400), false),
            Err(Reason::OurParent),
            "still the run that started us"
        );
        reuse(&source, 400, 9_999);
        assert_eq!(shared.stop(400, None, true), Ok("zsh".into()));
        assert_eq!(
            *lock(&source.signals),
            [
                (Pid(300), StopMode::AskToClose),
                (Pid(400), StopMode::Force)
            ]
        );
        reuse(&source, 400, 1_400);
        assert_eq!(shared.stop(400, None, true), Err(Reason::OurParent));
    }

    #[test]
    fn a_parent_that_exited_has_ended_and_the_one_above_it_stays_refused() {
        let (shared, source) = with_a_grandparent();
        assert_eq!(shared.stop(400, None, false), Err(Reason::OurParent));
        exit(&source, 400);
        lock(&source.processes)[0].ppid = Pid(1);
        assert_eq!(shared.stop(400, None, false), Err(Reason::Ended));
        assert_eq!(shared.stop(300, None, false), Err(Reason::OurParent));
        assert!(lock(&source.signals).is_empty());
    }

    #[test]
    fn a_failed_first_read_of_the_parents_is_read_again() {
        let (shared, source) = with_a_grandparent();
        let own = lock(&source.processes).remove(0);
        assert_eq!(shared.stop(400, None, true), Err(Reason::ParentsUnknown));
        lock(&source.processes).push(own);
        for pid in [400, 300] {
            assert_eq!(shared.stop(pid, None, true), Err(Reason::OurParent));
        }
        assert!(lock(&source.signals).is_empty());
        assert_eq!(shared.stop(11, None, true), Ok("node".into()));
    }

    #[test]
    fn while_the_parents_cannot_be_read_nothing_is_stopped() {
        let (shared, source) = with_a_grandparent();
        lock(&source.processes).push(ProcessSample {
            uid: 0,
            ..sample(60, 1, "node", 0)
        });
        exit(&source, ME as u32);
        assert_eq!(
            shared.refusal(11, 1_011, "node"),
            None,
            "the row keeps its Stop, which reads the parents again"
        );
        for pid in [400, 300, 11, 11] {
            let refused = shared.stop(pid, None, true).unwrap_err().to_string();
            assert!(refused.contains("whether it started Toolcrab"), "{refused}");
        }
        assert_eq!(shared.stop(60, None, true), Err(Reason::NotYours));
        assert_eq!(
            shared.stop(13, None, true),
            Err(Reason::Protected("Finder".into()))
        );
        assert!(lock(&source.signals).is_empty());
    }

    #[test]
    fn the_parents_are_read_once_when_the_read_was_good() {
        let (shared, source) = with_a_grandparent();
        let reads = || source.process_reads.swap(0, Ordering::SeqCst);
        shared.me();
        assert_eq!(reads(), 3, "Toolcrab, its parent, its grandparent");
        shared.me();
        shared.me();
        assert_eq!(reads(), 0);

        let (shared, source) = with_a_grandparent();
        let reads = || source.process_reads.swap(0, Ordering::SeqCst);
        exit(&source, ME as u32);
        shared.me();
        shared.me();
        assert_eq!(reads(), 2, "a failed read is tried again each time");
    }

    #[test]
    fn a_parent_gone_before_the_first_read_ends_the_chain_for_good() {
        let (shared, source) = with_a_grandparent();
        exit(&source, 300);
        assert_eq!(shared.stop(400, None, true), Err(Reason::OurParent));
        source.process_reads.store(0, Ordering::SeqCst);
        shared.me();
        assert_eq!(source.process_reads.load(Ordering::SeqCst), 0, "kept");
        assert_eq!(source.reads.load(Ordering::SeqCst), 1, "listed once");
        lock(&source.processes).push(sample(300, 1, "node", 0));
        assert_eq!(
            shared.stop(300, None, true),
            Ok("node".into()),
            "a new process with its pid"
        );
    }

    #[test]
    fn a_living_parent_whose_read_fails_stays_in_the_chain() {
        let own = || Some(sample(ME, 400, "toolcrab", 0));
        let parent = || Some(sample(400, 300, "zsh", 0));
        for (case, answers, lists) in [
            ("the parent, once", vec![own(), None, own()], 0),
            ("the parent, twice", vec![own(), None, own(), None], 1),
            (
                "the grandparent, once",
                vec![own(), parent(), None, parent()],
                0,
            ),
            (
                "the grandparent, twice",
                vec![own(), parent(), None, parent(), None],
                1,
            ),
        ] {
            let (shared, source) = with_a_grandparent();
            *lock(&source.next_reads) = answers.into();
            assert_eq!(
                shared.me().ancestors,
                Some(vec![(400, 1_400), (300, 1_300)]),
                "{case}"
            );
            assert!(lock(&source.next_reads).is_empty(), "{case}");
            assert_eq!(source.reads.load(Ordering::SeqCst), lists, "{case}");
            for pid in [400, 300] {
                assert_eq!(
                    shared.stop(pid, None, true),
                    Err(Reason::OurParent),
                    "{case}: {pid}"
                );
            }
            assert!(lock(&source.signals).is_empty(), "{case}");
            assert_eq!(shared.stop(11, None, true), Ok("node".into()), "{case}");
        }
    }

    #[test]
    fn a_parent_that_is_never_readable_ends_the_chain_and_stop_stays_usable() {
        for (hidden, protected) in [(400, vec![]), (300, vec![(400, 1_400)])] {
            let (shared, source) = with_a_grandparent();
            exit(&source, hidden);
            assert_eq!(shared.stop(11, None, true), Ok("node".into()), "{hidden}");
            assert_eq!(shared.me().ancestors, Some(protected), "{hidden}");
        }
    }

    #[test]
    fn a_parent_missing_from_a_failed_list_leaves_the_chain_unknown() {
        let (shared, source) = with_a_grandparent();
        let own = lock(&source.processes).remove(0);
        *lock(&source.next_reads) = vec![Some(own.clone()), None, Some(own.clone()), None].into();
        assert_eq!(shared.me().ancestors, None, "a list without Toolcrab");
        assert_eq!(source.reads.load(Ordering::SeqCst), 1);
        lock(&source.processes).push(own);
        for pid in [400, 300] {
            assert_eq!(shared.stop(pid, None, true), Err(Reason::OurParent));
        }
    }

    #[test]
    fn a_read_that_fails_half_way_or_meets_a_changed_parent_is_not_kept() {
        let own = |ppid| Some(sample(ME, ppid, "toolcrab", 0));
        let parent = |ppid| Some(sample(400, ppid, "zsh", 0));
        for (case, answers) in [
            ("the parent, then Toolcrab", vec![own(400), None, None]),
            ("the parent exits meanwhile", vec![own(400), None, own(1)]),
            (
                "the grandparent, then the parent",
                vec![own(400), parent(300), None, None],
            ),
            (
                "the grandparent exits meanwhile",
                vec![own(400), parent(300), None, parent(1)],
            ),
        ] {
            let (shared, source) = with_a_grandparent();
            *lock(&source.next_reads) = answers.into();
            shared.me();
            assert!(lock(&source.next_reads).is_empty(), "{case}");
            for pid in [400, 300] {
                assert_eq!(
                    shared.stop(pid, None, true),
                    Err(Reason::OurParent),
                    "{case}: {pid}"
                );
            }
        }
    }

    #[test]
    fn at_most_32_parents_are_followed_and_a_loop_of_parents_ends() {
        let parents_of = |parents: i32| {
            let (shared, source) = shared();
            let last = ME + parents;
            *lock(&source.processes) = (ME..=last)
                .map(|pid| sample(pid, if pid == last { 1 } else { pid + 1 }, "zsh", 0))
                .collect();
            shared.me().ancestors.unwrap()
        };
        for (parents, followed) in [(0, 0), (1, 1), (31, 31), (32, 32), (33, 32), (60, 32)] {
            let expected: Vec<(i32, i64)> = (1..=followed)
                .map(|n| (ME + n, 1_000 + i64::from(ME + n)))
                .collect();
            assert_eq!(parents_of(parents), expected, "{parents} parents");
        }

        let (shared, source) = shared();
        *lock(&source.processes) = vec![
            sample(ME, 400, "toolcrab", 0),
            sample(400, 401, "zsh", 0),
            sample(401, 400, "zsh", 0),
        ];
        assert_eq!(
            shared.me().ancestors,
            Some(vec![(400, 1_400), (401, 1_401)])
        );
    }

    #[test]
    fn the_system_source_reads_this_process() {
        let own = Pid(std::process::id());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let process = SystemSource.process(own).unwrap();
        assert_eq!(process.pid, own);
        assert_eq!(SystemSource.me(), (own.0 as i32, process.uid));
        assert!(SystemSource.processes().iter().any(|p| p.pid == own));
        let sockets = SystemSource.sockets(own);
        assert!(
            sockets.iter().any(|s| s.port == port && s.pid == own),
            "{sockets:?}"
        );
        let folder = SystemSource.working_dir(own).map(std::path::PathBuf::from);
        if cfg!(windows) {
            assert_eq!(folder, None);
        } else {
            let here = std::env::current_dir().unwrap().canonicalize().unwrap();
            assert_eq!(folder, Some(here));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_system_source_finds_the_app_of_a_path() {
        let path = "/Applications/Editor.app/Contents/MacOS/Editor";
        let app = SystemSource.app_group(Pid(11), Some(path)).unwrap();
        assert_eq!((app.name.as_str(), app.is_main), ("Editor", true));
        assert_eq!(SystemSource.app_group(Pid(11), Some("/bin/zsh")), None);
    }

    #[test]
    fn the_system_source_protects_what_this_session_needs() {
        let needed = if cfg!(target_os = "macos") {
            "WindowServer"
        } else if cfg!(windows) {
            "explorer.exe"
        } else {
            "gnome-shell"
        };
        let shared = Shared::new(Box::new(SystemSource));
        assert_eq!(
            shared.refusal(i32::MAX, 0, needed),
            Some(Reason::Protected(needed.into()))
        );
        assert_eq!(shared.refusal(i32::MAX, 0, "node"), None);
    }

    #[test]
    fn a_forced_stop_ends_a_real_child_but_not_another_run_of_its_pid() {
        let mut command = if cfg!(windows) {
            let mut ping = std::process::Command::new("ping.exe");
            ping.args(["-n", "60", "127.0.0.1"]);
            ping
        } else {
            let mut sleep = std::process::Command::new("sleep");
            sleep.arg("60");
            sleep
        };
        let mut child = command.stdout(std::process::Stdio::null()).spawn().unwrap();
        let pid = i32::try_from(child.id()).unwrap();
        let shared = Shared::new(Box::new(SystemSource));
        let started = shared.process(pid).map(|process| process.started_us);
        let other_run = shared.stop(pid, started.map(|at| at + 1), true);
        let survived = child.try_wait().unwrap().is_none();
        let stopped = shared.stop(pid, started, true);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut ended = false;
        while !ended && Instant::now() < deadline {
            ended = child.try_wait().unwrap().is_some();
            thread::sleep(Duration::from_millis(5));
        }
        let _ = child.kill();
        let _ = child.wait();
        assert!(started.is_some());
        assert_eq!(other_run, Err(Reason::Ended));
        assert!(survived, "a start time that differs sends nothing");
        assert!(stopped.is_ok(), "{stopped:?}");
        assert!(ended, "still running 5 s after the stop");
    }
}
