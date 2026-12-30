//! The Homebrew logic: one worker thread that reads the package lists (when the section shows, on
//! Refresh, and every [`crate::HomebrewSettings::check_every_hours`]) and runs one operation at a
//! time (upgrade one, upgrade all, update), streaming its output into a bounded log. Must not
//! import gpui.

pub mod brew;
pub mod parse;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use anyhow::Result;
use toolcrab_core::fault::Fault;

use brew::{Action, Exit, INSTALLED_ARGS, OUTDATED_ARGS, Output, READ_TIMEOUT, Runner};
use parse::Package;

/// An operation's log keeps this many lines; older ones are dropped.
pub const LOG_LINES: usize = 500;
/// The first timed check waits this long after the start, so it does not slow the launch.
pub const FIRST_CHECK_DELAY: Duration = Duration::from_secs(30);
/// Showing the section reads Homebrew again unless the last read ended less than this ago, so
/// flipping between surfaces does not start `brew` each time.
pub const SHOW_FRESH: Duration = Duration::from_secs(10);
/// At most this many lines of brew's output go into an error message.
const ERROR_LINES: usize = 3;

/// Where `brew` is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Brew {
    /// Not looked for yet.
    #[default]
    Unknown,
    Missing,
    Found(PathBuf),
}

/// The last lines of an operation's output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Log {
    lines: VecDeque<String>,
    limit: usize,
    /// Lines dropped from the front so far.
    pub dropped: usize,
    /// Lines pushed so far, cleared ones too.
    pushed: usize,
}

impl Log {
    pub fn new(limit: usize) -> Self {
        Self {
            lines: VecDeque::new(),
            limit: limit.max(1),
            dropped: 0,
            pushed: 0,
        }
    }

    pub fn push(&mut self, line: String) {
        if self.lines.len() == self.limit {
            self.lines.pop_front();
            self.dropped += 1;
        }
        self.lines.push_back(line);
        self.pushed += 1;
    }

    pub fn lines(&self) -> impl Iterator<Item = &str> {
        self.lines.iter().map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    /// The number of the oldest kept line, counting every line pushed (0 is the first ever);
    /// a line keeps its number while older ones drop or are cleared.
    pub fn first_number(&self) -> usize {
        self.pushed - self.lines.len()
    }

    /// The kept line numbered `number` (see [`Self::first_number`]).
    pub fn numbered(&self, number: usize) -> Option<&str> {
        let ix = number.checked_sub(self.first_number())?;
        self.lines.get(ix).map(String::as_str)
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.dropped = 0;
    }

    /// The kept lines, one per line.
    pub fn text(&self) -> String {
        self.lines().collect::<Vec<_>>().join("\n")
    }
}

/// Where an operation is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Running,
    Succeeded,
    /// `code` is `None` when brew could not start or was ended by a signal.
    Failed {
        code: Option<i32>,
    },
    Cancelled,
}

/// The operation that runs or ran last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation {
    pub action: Action,
    pub started: Instant,
    pub ended: Option<Instant>,
    pub phase: Phase,
    pub log: Log,
    /// Why brew could not run at all; shown after the log.
    pub failure: Option<RunFailure>,
    /// Cancel was pressed; the child is being ended.
    pub cancelling: bool,
    /// The output shows `sudo` asking for a password, which only a terminal can answer.
    pub needs_terminal: bool,
}

/// Why an operation could not run brew. `Display` is the English line the log's Copy carries;
/// the UI shows its own sentence ([`crate::ui::logic::failure_text`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunFailure {
    NotFound,
    Spawn(Fault),
}

impl std::fmt::Display for RunFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => write!(f, "brew was not found."),
            Self::Spawn(fault) => write!(f, "Could not run brew: {}", fault.reason),
        }
    }
}

impl Operation {
    /// The log as Copy exports it: the kept lines, then the failure (in English).
    pub fn transcript(&self) -> String {
        let mut lines: Vec<String> = self.log.lines().map(String::from).collect();
        lines.extend(self.failure.as_ref().map(ToString::to_string));
        lines.join("\n")
    }

    pub fn running(&self) -> bool {
        self.phase == Phase::Running
    }

    /// How long it ran (so far).
    pub fn elapsed(&self, now: Instant) -> Duration {
        self.ended
            .unwrap_or(now)
            .saturating_duration_since(self.started)
    }
}

/// Whether an output line shows `sudo` wanting a password without a terminal.
pub fn asks_for_password(line: &str) -> bool {
    let line = line.to_ascii_lowercase();
    [
        "a terminal is required",
        "a password is required",
        "no tty present",
        "askpass",
    ]
    .iter()
    .any(|sign| line.contains(sign))
}

/// Why an operation did not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NotInstalled,
    Busy,
    BadName(String),
    Pinned(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::NotInstalled => write!(f, "Homebrew is not installed (https://brew.sh)"),
            Refusal::Busy => write!(f, "wait until the running Homebrew task ends"),
            Refusal::BadName(name) => write!(f, "`{name}` is not a Homebrew package name"),
            Refusal::Pinned(name) => write!(f, "{name} is pinned; unpin it in Terminal first"),
        }
    }
}

impl std::error::Error for Refusal {}

/// Why a check failed. `Display` is the English text the commands return and the log keeps; the
/// UI shows its own sentence ([`crate::ui::logic::check_error_text`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckError {
    /// `brew` could not be started.
    Run(Fault),
    /// `brew <command>` ran longer than `seconds`.
    TimedOut { command: String, seconds: u64 },
    /// `brew <command>` ended with `code` (`None`: `signal`, its number if known); `detail` is the
    /// first lines brew printed, empty when it printed nothing.
    Failed {
        command: String,
        code: Option<i32>,
        signal: Option<i32>,
        detail: String,
    },
    /// brew's answer could not be read; why, in English.
    Unreadable(String),
}

impl std::fmt::Display for CheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CheckError::Run(fault) => write!(f, "could not run brew: {}", fault.reason),
            CheckError::TimedOut { command, seconds } => {
                write!(f, "`brew {command}` took longer than {seconds} s")
            }
            CheckError::Failed {
                command,
                code,
                signal,
                detail,
            } => {
                let end = ended_by(*code, *signal);
                write!(f, "`brew {command}` failed ({end})")?;
                if !detail.is_empty() {
                    write!(f, ": {detail}")?;
                }
                Ok(())
            }
            CheckError::Unreadable(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for CheckError {}

/// How brew ended, in English: its exit code, or a signal when there is none.
fn ended_by(code: Option<i32>, signal: Option<i32>) -> String {
    match (code, signal) {
        (Some(code), _) => format!("exit {code}"),
        (None, Some(signal)) => format!("signal {signal}"),
        (None, None) => "a signal".to_string(),
    }
}

/// What the UI and the commands see.
#[derive(Debug, Clone, Default)]
pub struct State {
    pub brew: Brew,
    /// Every installed package, in brew's order.
    pub packages: Vec<Package>,
    /// When the lists were last read without an error.
    pub checked_at: Option<SystemTime>,
    /// A check is asked for or runs.
    pub checking: bool,
    /// Why the last check failed.
    pub check_error: Option<CheckError>,
    pub operation: Option<Operation>,
}

impl State {
    /// A check or an operation runs (or is about to).
    pub fn busy(&self) -> bool {
        self.checking || self.operation.as_ref().is_some_and(Operation::running)
    }

    /// The packages "Upgrade" may act on.
    pub fn upgradable(&self) -> usize {
        self.packages.iter().filter(|p| p.upgradable()).count()
    }

    /// The upgradable packages that are not dependencies.
    pub fn upgradable_top_level(&self) -> usize {
        self.packages
            .iter()
            .filter(|p| p.upgradable() && !p.dependency)
            .count()
    }
}

/// The worker sleeps at most this long at a time: its wait runs on the monotonic clock, which
/// stands still while the Mac sleeps, so the wall clock is looked at again this often.
const RECHECK: Duration = Duration::from_secs(60);

/// A moment on both clocks: the wall clock keeps running while the Mac sleeps, the monotonic
/// one never goes back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub wall: SystemTime,
    pub mono: Instant,
}

impl Stamp {
    pub fn now() -> Self {
        Self {
            wall: SystemTime::now(),
            mono: Instant::now(),
        }
    }

    /// The time since `earlier` by whichever clock moved further; a wall clock set back counts
    /// as not moved.
    fn since(self, earlier: Stamp) -> Duration {
        let wall = self.wall.duration_since(earlier.wall).unwrap_or_default();
        wall.max(self.mono.saturating_duration_since(earlier.mono))
    }
}

/// Whether the timer asks for a check at `now`: never without an interval or a `brew`; first
/// [`FIRST_CHECK_DELAY`] after `started`, then `interval` after the last attempt.
pub fn due(
    interval: Option<Duration>,
    last_attempt: Option<Stamp>,
    started: Stamp,
    brew_missing: bool,
    now: Stamp,
) -> bool {
    match (interval, last_attempt) {
        (None, _) => false,
        _ if brew_missing => false,
        (Some(_), None) => now.since(started) >= FIRST_CHECK_DELAY,
        (Some(interval), Some(at)) => now.since(at) >= interval,
    }
}

/// Whether showing the section at `now` reads Homebrew again: packages change outside
/// Toolcrab (`brew install` in a terminal), so every surface reads when it shows, unless a
/// read was attempted within [`SHOW_FRESH`].
pub fn stale_on_show(last_attempt: Option<Stamp>, now: Stamp) -> bool {
    last_attempt.is_none_or(|at| now.since(at) >= SHOW_FRESH)
}

/// How long the worker may sleep before it looks at the timer again (`None`: until woken).
fn sleep_for(
    interval: Option<Duration>,
    last_attempt: Option<Stamp>,
    started: Stamp,
    now: Stamp,
) -> Option<Duration> {
    let interval = interval?;
    let (from, wait) = match last_attempt {
        None => (started, FIRST_CHECK_DELAY),
        Some(at) => (at, interval),
    };
    Some(wait.saturating_sub(now.since(from)).min(RECHECK))
}

/// Whether a check runs `brew update` first: the package index (renewed at `index_at`, `None`:
/// unknown) is older than `max_age`, and no update was tried within `max_age` (`last_update`),
/// so an index that `brew update` does not renew costs at most one try per `max_age`.
pub fn index_stale(
    index_at: Option<SystemTime>,
    last_update: Option<Stamp>,
    max_age: Duration,
    now: Stamp,
) -> bool {
    let tried_lately = last_update.is_some_and(|at| now.since(at) < max_age);
    let old = index_at.is_none_or(|at| now.wall.duration_since(at).unwrap_or_default() >= max_age);
    old && !tried_lately
}

/// How old the package index may be: the timer's interval, or without one the default
/// interval.
fn index_max_age(interval: Option<Duration>) -> Duration {
    interval
        .or_else(|| interval_from_hours(crate::HomebrewSettings::default().check_every_hours))
        .unwrap_or(Duration::MAX)
}

/// Hours between timed checks as a duration; 0 means never.
pub fn interval_from_hours(hours: u32) -> Option<Duration> {
    (hours > 0).then(|| Duration::from_secs(u64::from(hours) * 3600))
}

pub type OnChange = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Inner {
    state: State,
    interval: Option<Duration>,
    last_attempt: Option<Stamp>,
    /// When a check last tried `brew update` ([`index_stale`]).
    last_update: Option<Stamp>,
    /// An operation was started and the worker has not taken it yet.
    queued: bool,
    stopping: bool,
    started: Option<Stamp>,
}

/// What the worker, the UI and the commands share; lives as long as the feature.
pub struct Shared {
    inner: Mutex<Inner>,
    wake: Condvar,
    cancel: AtomicBool,
    /// The worker is stopping: a running read is ended. Apart from `cancel`, which stays set
    /// after a cancelled operation whose follow-up check must still run.
    halt: AtomicBool,
    runner: Box<dyn Runner>,
    on_change: Mutex<Option<OnChange>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The first lines of `stderr` (else of `stdout`), joined with spaces.
fn first_lines(output: &Output) -> String {
    let text = if output.stderr.trim().is_empty() {
        &output.stdout
    } else {
        &output.stderr
    };
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(ERROR_LINES)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The JSON of a read, or why it failed.
fn read_json(
    runner: &dyn Runner,
    brew: &std::path::Path,
    args: &[&str],
    stop: &AtomicBool,
) -> Result<String, CheckError> {
    let command = args.first().copied().unwrap_or_default().to_string();
    let output = runner
        .read(brew, args, READ_TIMEOUT, stop)
        .map_err(|error| CheckError::Run(Fault::of(&error.into())))?;
    if output.timed_out {
        return Err(CheckError::TimedOut {
            command,
            seconds: READ_TIMEOUT.as_secs(),
        });
    }
    match output.code {
        Some(0) => Ok(output.stdout),
        code => Err(CheckError::Failed {
            command,
            code,
            signal: output.signal,
            detail: first_lines(&output),
        }),
    }
}

impl Shared {
    pub fn new(runner: Box<dyn Runner>) -> Self {
        Self {
            inner: Mutex::default(),
            wake: Condvar::new(),
            cancel: AtomicBool::new(false),
            halt: AtomicBool::new(false),
            runner,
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

    /// A copy of the state now.
    pub fn state(&self) -> State {
        lock(&self.inner).state.clone()
    }

    /// `f` on the state now, without copying it. `f` holds the lock: it must not call [`Shared`].
    pub fn read<R>(&self, f: impl FnOnce(&State) -> R) -> R {
        f(&lock(&self.inner).state)
    }

    /// The timer's interval (`None`: no timed checks).
    pub fn set_interval(&self, interval: Option<Duration>) {
        lock(&self.inner).interval = interval;
        self.wake.notify_all();
    }

    /// Asks for a check unless one runs or is asked for, or an operation runs. True when asked.
    pub fn refresh(&self) -> bool {
        let asked = {
            let mut inner = lock(&self.inner);
            if inner.state.busy() || inner.stopping {
                false
            } else {
                inner.state.checking = true;
                true
            }
        };
        if asked {
            self.wake.notify_all();
            self.notify();
        }
        asked
    }

    /// A surface shows the section: asks for a check when the last one is older than
    /// [`SHOW_FRESH`]. True when asked.
    pub fn shown(&self) -> bool {
        let stale = stale_on_show(lock(&self.inner).last_attempt, Stamp::now());
        stale && self.refresh()
    }

    /// Starts `action` unless something runs. The worker takes it at once.
    pub fn start(&self, action: Action) -> Result<(), Refusal> {
        {
            let mut inner = lock(&self.inner);
            if inner.state.brew == Brew::Missing {
                return Err(Refusal::NotInstalled);
            }
            if inner.state.busy() || inner.stopping {
                return Err(Refusal::Busy);
            }
            if let Action::Upgrade { name, kind } = &action {
                if !brew::valid_name(name) {
                    return Err(Refusal::BadName(name.clone()));
                }
                let pinned = inner
                    .state
                    .packages
                    .iter()
                    .any(|p| p.kind == *kind && p.full_name == *name && p.pinned);
                if pinned {
                    return Err(Refusal::Pinned(name.clone()));
                }
            }
            self.cancel.store(false, Ordering::SeqCst);
            inner.state.operation = Some(Operation {
                action,
                started: Instant::now(),
                ended: None,
                phase: Phase::Running,
                log: Log::new(LOG_LINES),
                failure: None,
                cancelling: false,
                needs_terminal: false,
            });
            inner.queued = true;
        }
        self.wake.notify_all();
        self.notify();
        Ok(())
    }

    /// Ends the running operation's child (SIGTERM, then SIGKILL).
    pub fn cancel(&self) {
        {
            let mut inner = lock(&self.inner);
            match inner.state.operation.as_mut() {
                Some(operation) if operation.running() => operation.cancelling = true,
                _ => return,
            }
        }
        self.cancel.store(true, Ordering::SeqCst);
        self.notify();
    }

    /// Hides a finished operation's card.
    pub fn dismiss(&self) {
        {
            let mut inner = lock(&self.inner);
            if inner
                .state
                .operation
                .as_ref()
                .is_some_and(Operation::running)
            {
                return;
            }
            inner.state.operation = None;
        }
        self.notify();
    }

    pub fn clear_log(&self) {
        if let Some(operation) = lock(&self.inner).state.operation.as_mut() {
            operation.log.clear();
            operation.failure = None;
        }
        self.notify();
    }

    /// Runs `brew update` when the package index is older than the interval ([`index_stale`]), so
    /// the check sees new versions; a failure is logged and the check goes on with the old index.
    fn update_index(&self, brew: &std::path::Path) {
        let (max_age, last_update) = {
            let inner = lock(&self.inner);
            (index_max_age(inner.interval), inner.last_update)
        };
        let now = Stamp::now();
        if last_update.is_some_and(|at| now.since(at) < max_age) {
            return;
        }
        let index_at = self.runner.index_updated(brew, &self.halt);
        if !index_stale(index_at, last_update, max_age, now) {
            return;
        }
        lock(&self.inner).last_update = Some(now);
        let argv = Action::Update.argv();
        let args: Vec<&str> = argv.iter().map(String::as_str).collect();
        match self.runner.read(brew, &args, READ_TIMEOUT, &self.halt) {
            Ok(output) if output.code == Some(0) && !output.timed_out => {
                log::info!("brew update: the package index is renewed");
            }
            Ok(output) if output.timed_out => {
                log::warn!("brew update ran longer than {} s", READ_TIMEOUT.as_secs());
            }
            Ok(output) => log::warn!(
                "brew update failed ({}): {}",
                ended_by(output.code, output.signal),
                first_lines(&output)
            ),
            Err(error) => log::warn!("brew update: {error}"),
        }
    }

    /// Renews an old package index ([`Self::update_index`]), then reads both lists and stores them
    /// (or the error, which it also logs).
    fn check(&self) {
        let brew = self.runner.locate();
        let unreadable = |error: anyhow::Error| CheckError::Unreadable(format!("{error:#}"));
        let result = brew.as_ref().map(|path| {
            self.update_index(path);
            read_json(self.runner.as_ref(), path, &OUTDATED_ARGS, &self.halt)
                .and_then(|old| {
                    read_json(self.runner.as_ref(), path, &INSTALLED_ARGS, &self.halt)
                        .map(|all| (old, all))
                })
                .and_then(|(old, all)| {
                    let outdated = parse::outdated(&old).map_err(unreadable)?;
                    let installed = parse::installed(&all).map_err(unreadable)?;
                    Ok(parse::merge(installed, outdated))
                })
        });
        if self.halt.load(Ordering::SeqCst) {
            return;
        }
        if let Some(Err(error)) = &result {
            log::warn!("Homebrew check: {error}");
        }
        {
            let mut inner = lock(&self.inner);
            inner.last_attempt = Some(Stamp::now());
            inner.state.checking = false;
            match (brew, result) {
                (None, _) | (_, None) => {
                    inner.state.brew = Brew::Missing;
                    inner.state.packages.clear();
                    inner.state.check_error = None;
                }
                (Some(path), Some(Ok(packages))) => {
                    inner.state.brew = Brew::Found(path);
                    inner.state.packages = packages;
                    inner.state.checked_at = Some(SystemTime::now());
                    inner.state.check_error = None;
                }
                (Some(path), Some(Err(error))) => {
                    inner.state.brew = Brew::Found(path);
                    inner.state.check_error = Some(error);
                }
            }
        }
        self.notify();
    }

    /// Runs the queued operation to its end and logs a failure, then reads the lists again.
    fn run_operation(&self) {
        let (action, brew) = {
            let mut inner = lock(&self.inner);
            inner.queued = false;
            let Some(operation) = inner.state.operation.as_ref() else {
                return;
            };
            (operation.action.clone(), self.runner.locate())
        };
        let log_failure = |why: String| {
            if !self.cancel.load(Ordering::SeqCst) {
                log::warn!("{}: {why}", action.terminal_command());
            }
        };
        let finish = |phase: Phase, failure: Option<RunFailure>| {
            if let Some(failure) = &failure {
                log_failure(failure.to_string());
            }
            let mut inner = lock(&self.inner);
            if let Some(operation) = inner.state.operation.as_mut() {
                operation.failure = failure;
                operation.phase = if operation.cancelling {
                    Phase::Cancelled
                } else {
                    phase
                };
                operation.ended = Some(Instant::now());
            }
            inner.state.checking = true;
        };
        match brew {
            None => {
                lock(&self.inner).state.brew = Brew::Missing;
                finish(Phase::Failed { code: None }, Some(RunFailure::NotFound));
            }
            Some(brew) => {
                let mut on_line = |line: String| {
                    {
                        let mut inner = lock(&self.inner);
                        if let Some(operation) = inner.state.operation.as_mut() {
                            operation.needs_terminal |= asks_for_password(&line);
                            operation.log.push(line);
                        }
                    }
                    self.notify();
                };
                let result = self
                    .runner
                    .stream(&brew, &action.argv(), &self.cancel, &mut on_line);
                match result {
                    Ok(Exit { code: Some(0), .. }) => finish(Phase::Succeeded, None),
                    Ok(Exit { code, signal }) => {
                        log_failure(format!("failed ({})", ended_by(code, signal)));
                        finish(Phase::Failed { code }, None);
                    }
                    Err(error) => finish(
                        Phase::Failed { code: None },
                        Some(RunFailure::Spawn(Fault::of(&error.into()))),
                    ),
                }
            }
        }
        self.notify();
        if !lock(&self.inner).stopping {
            self.check();
        }
    }

    /// The worker loop: an operation first, then an asked-for or timed check; else sleeps.
    fn run(&self) {
        loop {
            let task = {
                let mut inner = lock(&self.inner);
                loop {
                    if inner.stopping {
                        return;
                    }
                    let now = Stamp::now();
                    let started = *inner.started.get_or_insert(now);
                    if inner.queued {
                        break Task::Operation;
                    }
                    let missing = inner.state.brew == Brew::Missing;
                    let timed = !inner.state.busy()
                        && due(inner.interval, inner.last_attempt, started, missing, now);
                    if inner.state.checking || timed {
                        inner.state.checking = true;
                        break Task::Check;
                    }
                    inner = match sleep_for(inner.interval, inner.last_attempt, started, now) {
                        Some(wait) => {
                            self.wake
                                .wait_timeout(inner, wait.max(Duration::from_millis(10)))
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .0
                        }
                        None => self
                            .wake
                            .wait(inner)
                            .unwrap_or_else(|poisoned| poisoned.into_inner()),
                    };
                }
            };
            match task {
                Task::Operation => self.run_operation(),
                Task::Check => {
                    self.notify();
                    self.check();
                }
            }
        }
    }

    /// Looks for `brew` once at the start, so the UI can say at once when it is missing.
    fn locate_now(&self) {
        let found = self.runner.locate();
        {
            let mut inner = lock(&self.inner);
            if inner.state.brew == Brew::Unknown {
                inner.state.brew = found.map_or(Brew::Missing, Brew::Found);
            }
        }
        self.notify();
    }

    fn stop_thread(&self) {
        lock(&self.inner).stopping = true;
        self.cancel.store(true, Ordering::SeqCst);
        self.halt.store(true, Ordering::SeqCst);
        self.wake.notify_all();
    }
}

enum Task {
    Operation,
    Check,
}

/// Runs the worker thread while it exists.
pub struct Worker {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn start(shared: Arc<Shared>) -> Result<Self> {
        {
            let mut inner = lock(&shared.inner);
            inner.stopping = false;
            inner.started = Some(Stamp::now());
        }
        let worker = shared.clone();
        let thread = thread::Builder::new()
            .name("toolcrab-homebrew".into())
            .spawn(move || {
                worker.locate_now();
                worker.run();
            })?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }
}

impl Drop for Worker {
    /// Cancels a running operation and forgets the lists.
    fn drop(&mut self) {
        self.shared.stop_thread();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        {
            let mut inner = lock(&self.shared.inner);
            let interval = inner.interval;
            *inner = Inner {
                interval,
                ..Inner::default()
            };
        }
        self.shared.cancel.store(false, Ordering::SeqCst);
        self.shared.halt.store(false, Ordering::SeqCst);
        self.shared.notify();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use brew::Kind;
    use std::io::ErrorKind;
    use std::path::Path;
    use std::sync::mpsc;

    use toolcrab_core::fault::Cause;
    use toolcrab_core::testing::{capture_logs, logged};

    /// The text of the fake's OS errors.
    pub(crate) const RAW: &str = "raw words (os error 13)";

    /// What the fake brew answers and what it was asked.
    pub(crate) struct FakeRunner {
        pub brew: Mutex<Option<PathBuf>>,
        pub outdated: Mutex<Output>,
        pub installed: Mutex<Output>,
        /// Lines an operation prints, then its exit code.
        pub lines: Mutex<Vec<String>>,
        pub code: Mutex<Option<i32>>,
        /// The signal that ends an operation without an exit code.
        pub signal: Mutex<Option<i32>>,
        /// An operation waits for a message here before it ends (or for the cancel).
        pub hold: Mutex<Option<mpsc::Receiver<()>>>,
        /// A read waits for a message here before it answers (or for the stop).
        pub read_hold: Mutex<Option<mpsc::Receiver<()>>>,
        pub reads: Mutex<Vec<Vec<String>>>,
        pub streams: Mutex<Vec<Vec<String>>>,
        pub cancelled: AtomicBool,
        /// The error every check's read ends with.
        pub read_error: Mutex<Option<ErrorKind>>,
        /// The error every operation ends with, before it prints a line.
        pub stream_error: Mutex<Option<ErrorKind>>,
        /// What `index_updated` says.
        pub index_at: Mutex<Option<SystemTime>>,
    }

    pub(crate) fn ok(stdout: &str) -> Output {
        Output {
            code: Some(0),
            stdout: stdout.into(),
            ..Output::default()
        }
    }

    impl FakeRunner {
        pub(crate) fn new() -> Self {
            Self {
                brew: Mutex::new(Some("/opt/homebrew/bin/brew".into())),
                outdated: Mutex::new(ok(parse::tests::OUTDATED)),
                installed: Mutex::new(ok(parse::tests::INFO)),
                lines: Mutex::new(vec!["==> Upgrading".into(), "done".into()]),
                code: Mutex::new(Some(0)),
                signal: Mutex::default(),
                hold: Mutex::new(None),
                read_hold: Mutex::new(None),
                reads: Mutex::default(),
                streams: Mutex::default(),
                cancelled: AtomicBool::new(false),
                read_error: Mutex::default(),
                stream_error: Mutex::default(),
                index_at: Mutex::new(Some(SystemTime::now())),
            }
        }
    }

    impl Runner for Arc<FakeRunner> {
        fn locate(&self) -> Option<PathBuf> {
            lock(&self.brew).clone()
        }

        fn read(
            &self,
            _: &Path,
            args: &[&str],
            _: Duration,
            stop: &AtomicBool,
        ) -> std::io::Result<Output> {
            lock(&self.reads).push(args.iter().map(|arg| arg.to_string()).collect());
            let hold = lock(&self.read_hold).take();
            if let Some(hold) = hold {
                while hold.recv_timeout(Duration::from_millis(5)).is_err() {
                    if stop.load(Ordering::SeqCst) {
                        return Err(std::io::ErrorKind::Interrupted.into());
                    }
                }
            }
            if let Some(kind) = *lock(&self.read_error) {
                return Err(std::io::Error::new(kind, RAW));
            }
            Ok(match args.first() {
                Some(&"outdated") => lock(&self.outdated).clone(),
                Some(&"update") => ok(""),
                _ => lock(&self.installed).clone(),
            })
        }

        fn index_updated(&self, _: &Path, _: &AtomicBool) -> Option<SystemTime> {
            *lock(&self.index_at)
        }

        fn stream(
            &self,
            _: &Path,
            args: &[String],
            cancel: &AtomicBool,
            line: &mut dyn FnMut(String),
        ) -> std::io::Result<Exit> {
            lock(&self.streams).push(args.to_vec());
            if let Some(kind) = *lock(&self.stream_error) {
                return Err(std::io::Error::new(kind, RAW));
            }
            for text in lock(&self.lines).clone() {
                line(text);
            }
            let hold = lock(&self.hold).take();
            if let Some(hold) = hold {
                loop {
                    if cancel.load(Ordering::SeqCst) {
                        self.cancelled.store(true, Ordering::SeqCst);
                        return Ok(Exit::default());
                    }
                    if hold.recv_timeout(Duration::from_millis(5)).is_ok() {
                        break;
                    }
                }
            }
            Ok(Exit {
                code: *lock(&self.code),
                signal: *lock(&self.signal),
            })
        }
    }

    pub(crate) fn shared() -> (Arc<Shared>, Arc<FakeRunner>) {
        let runner = Arc::new(FakeRunner::new());
        (Arc::new(Shared::new(Box::new(runner.clone()))), runner)
    }

    /// A checked state that lists the outdated formulae `names`.
    pub(crate) fn with_outdated(names: &[&str]) -> Arc<Shared> {
        let (shared, _) = shared();
        {
            let state = &mut lock(&shared.inner).state;
            state.brew = Brew::Found("brew".into());
            state.checking = false;
            state.checked_at = Some(SystemTime::now());
            state.packages = names
                .iter()
                .map(|name| package(name, true, false, false))
                .collect();
        }
        shared
    }

    pub(crate) fn wait_for(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    impl Stamp {
        /// This moment plus `awake` on the monotonic clock and `wall` on the wall clock.
        fn later(self, awake: Duration, wall: Duration) -> Self {
            Self {
                wall: self.wall + wall,
                mono: self.mono + awake,
            }
        }
    }

    fn upgrade(name: &str) -> Action {
        Action::Upgrade {
            name: name.into(),
            kind: Kind::Formula,
        }
    }

    fn checked(shared: &Shared) -> bool {
        let state = shared.state();
        !state.checking && state.checked_at.is_some()
    }

    fn package(name: &str, outdated: bool, pinned: bool, dependency: bool) -> Package {
        Package {
            name: name.into(),
            full_name: name.into(),
            kind: Kind::Formula,
            installed: "1".into(),
            latest: outdated.then(|| "2".into()),
            pinned,
            desc: None,
            dependency,
        }
    }

    fn counts(packages: Vec<Package>) -> (usize, usize) {
        let state = State {
            packages,
            ..State::default()
        };
        (state.upgradable(), state.upgradable_top_level())
    }

    #[test]
    fn the_top_level_count_leaves_out_dependencies_and_pinned_packages() {
        assert_eq!(counts(Vec::new()), (0, 0));
        let deps = (0..3)
            .map(|n| package(&format!("dep{n}"), true, false, true))
            .collect();
        assert_eq!(counts(deps), (3, 0), "only dependencies outdated");
        assert_eq!(
            counts(vec![
                package("app", true, false, false),
                package("lib", true, false, true),
                package("current", false, false, false),
                package("current-lib", false, false, true),
            ]),
            (2, 1),
            "mixed"
        );
        assert_eq!(
            counts(vec![
                package("held", true, true, false),
                package("held-lib", true, true, true),
                package("app", true, false, false),
            ]),
            (1, 1),
            "pinned ones count nowhere"
        );
    }

    #[test]
    fn the_log_keeps_the_last_lines_and_counts_the_dropped() {
        let mut log = Log::new(3);
        assert!(log.is_empty());
        for n in 1..=3 {
            log.push(format!("{n}"));
        }
        assert_eq!(
            (log.text().as_str(), log.dropped),
            ("1\n2\n3", 0),
            "exactly full"
        );
        log.push("4".into());
        assert_eq!((log.text().as_str(), log.dropped), ("2\n3\n4", 1));
        for n in 5..=10 {
            log.push(format!("{n}"));
        }
        assert_eq!((log.len(), log.dropped), (3, 7));
        log.clear();
        assert!(log.is_empty() && log.dropped == 0);
        let mut one = Log::new(0);
        one.push("a".into());
        one.push("b".into());
        assert_eq!(one.text(), "b", "a zero limit still keeps the newest line");
    }

    #[test]
    fn the_timer_is_off_at_zero_waits_after_the_start_and_then_the_interval() {
        let start = Stamp::now();
        let hour = Duration::from_secs(3600);
        let ms = Duration::from_millis(1);
        let awake = |d: Duration| start.later(d, d);
        let due_at = |last: Option<Stamp>, now: Stamp| due(Some(hour), last, start, false, now);
        assert!(
            !due(None, None, start, false, awake(1000 * hour)),
            "0: never"
        );
        assert!(!due(None, Some(start), start, false, awake(1000 * hour)));
        assert!(!due_at(None, awake(FIRST_CHECK_DELAY - ms)));
        assert!(due_at(None, awake(FIRST_CHECK_DELAY)));
        assert!(!due_at(Some(start), awake(hour - ms)), "just before");
        assert!(due_at(Some(start), awake(hour)), "exactly");
        assert!(due_at(Some(start), awake(hour + ms)), "just after");
        assert!(due_at(Some(start), awake(30 * hour)), "long overdue");
        assert!(
            !due(Some(hour), Some(start), start, true, awake(2 * hour)),
            "no brew: nothing polls"
        );
        assert!(
            due_at(Some(start), start.later(Duration::ZERO, hour)),
            "the Mac slept an hour: the wall clock moved, the monotonic one did not"
        );
        assert!(
            due_at(Some(start), start.later(ms, 24 * hour)),
            "slept a day"
        );
        assert!(!due_at(Some(start), start.later(ms, hour - ms)));
        assert!(
            !due_at(Some(awake(hour)), start),
            "a clock before the attempt is not due"
        );
        let back = |awake_for: Duration| Stamp {
            wall: start.wall - 48 * hour,
            mono: start.mono + awake_for,
        };
        assert!(
            !due_at(Some(start), back(hour - ms)),
            "the wall clock went back: not due at once"
        );
        assert!(
            due_at(Some(start), back(hour)),
            "the wall clock went back: still due after the interval of awake time"
        );
        assert_eq!(sleep_for(None, None, start, start), None);
        assert_eq!(
            sleep_for(Some(hour), None, start, start),
            Some(FIRST_CHECK_DELAY)
        );
        assert_eq!(
            sleep_for(Some(hour), Some(start), start, awake(2 * hour)),
            Some(Duration::ZERO)
        );
        assert_eq!(
            sleep_for(Some(hour), Some(start), start, awake(10 * ms)),
            Some(RECHECK),
            "a long wait is cut, so a wake from sleep is noticed"
        );
        assert_eq!(
            sleep_for(Some(hour), Some(start), start, awake(hour - 10 * ms)),
            Some(10 * ms)
        );
        assert_eq!(
            sleep_for(Some(hour), Some(start), start, start.later(ms, hour)),
            Some(Duration::ZERO),
            "after a sleep the wall clock says it is time"
        );
        assert_eq!(interval_from_hours(0), None);
        assert_eq!(interval_from_hours(1), Some(hour));
        assert_eq!(interval_from_hours(24), Some(24 * hour));
    }

    #[test]
    fn a_check_reads_both_lists_with_their_flags() {
        let (shared, runner) = shared();
        let _worker = Worker::start(shared.clone()).unwrap();
        assert!(shared.refresh());
        wait_for("the check", || checked(&shared));
        let state = shared.state();
        assert_eq!(state.brew, Brew::Found("/opt/homebrew/bin/brew".into()));
        assert_eq!(state.packages.len(), 5);
        assert_eq!(state.upgradable(), 2, "pinned lang@3 does not count");
        assert_eq!(state.check_error, None);
        assert_eq!(
            *lock(&runner.reads),
            [
                vec!["outdated".to_string(), "--json=v2".into()],
                vec!["info".into(), "--json=v2".into(), "--installed".into()]
            ]
        );
    }

    #[test]
    fn the_index_is_renewed_when_older_than_the_interval_and_tried_once_per_interval() {
        let hour = Duration::from_secs(3600);
        let now = Stamp::now();
        let aged = |age: Duration| Some(now.wall - age);
        assert!(index_stale(None, None, hour, now), "unknown age");
        assert!(
            index_stale(aged(hour), None, hour, now),
            "exactly the interval"
        );
        assert!(index_stale(aged(30 * hour), None, hour, now));
        assert!(!index_stale(
            aged(hour - Duration::from_secs(1)),
            None,
            hour,
            now
        ));
        assert!(!index_stale(aged(Duration::ZERO), None, hour, now));
        assert!(
            !index_stale(Some(now.wall + hour), None, hour, now),
            "renewed after now (the clock went back): fresh"
        );
        let tried = |ago: Duration| {
            Some(Stamp {
                wall: now.wall - ago,
                mono: now.mono,
            })
        };
        assert!(
            !index_stale(None, tried(hour - Duration::from_secs(1)), hour, now),
            "tried within the interval: not again"
        );
        assert!(
            index_stale(None, tried(hour), hour, now),
            "tried an interval ago"
        );
        assert_eq!(index_max_age(Some(hour)), hour);
        assert_eq!(
            index_max_age(None),
            6 * hour,
            "no timer: the default interval"
        );
    }

    #[test]
    fn a_check_with_an_old_index_updates_it_first_and_not_again_soon() {
        let (shared, runner) = shared();
        shared.set_interval(Some(Duration::from_secs(3600)));
        *lock(&runner.index_at) = Some(SystemTime::now() - Duration::from_secs(2 * 3600));
        let _worker = Worker::start(shared.clone()).unwrap();
        assert!(shared.refresh());
        wait_for("the check", || checked(&shared));
        let update = vec!["update".to_string()];
        let outdated = vec!["outdated".to_string(), "--json=v2".into()];
        assert_eq!(lock(&runner.reads)[..2], [update.clone(), outdated.clone()]);
        assert_eq!(shared.state().packages.len(), 5);
        lock(&runner.reads).clear();
        assert!(shared.refresh());
        wait_for("the second check", || checked(&shared));
        assert_eq!(
            lock(&runner.reads)[0],
            outdated,
            "the index brew left old is not updated again within the interval"
        );
    }

    #[test]
    fn a_check_with_a_fresh_index_runs_no_update() {
        let (shared, runner) = shared();
        shared.set_interval(None);
        *lock(&runner.index_at) = Some(SystemTime::now() - Duration::from_secs(3600));
        let _worker = Worker::start(shared.clone()).unwrap();
        assert!(shared.refresh());
        wait_for("the check", || checked(&shared));
        assert!(
            lock(&runner.reads).iter().all(|args| args[0] != "update"),
            "an hour old, under the default six hours: {:?}",
            lock(&runner.reads)
        );
    }

    #[test]
    fn a_failed_read_keeps_the_old_list_and_says_why() {
        let (shared, runner) = shared();
        let _worker = Worker::start(shared.clone()).unwrap();
        shared.refresh();
        wait_for("the first check", || checked(&shared));
        *lock(&runner.outdated) = Output {
            code: Some(1),
            stderr: "Error: no network\nline two\nline three\nline four\n".into(),
            ..Output::default()
        };
        shared.refresh();
        wait_for("the failed check", || {
            let state = shared.state();
            !state.checking && state.check_error.is_some()
        });
        let state = shared.state();
        assert_eq!(
            state.check_error,
            Some(CheckError::Failed {
                command: "outdated".into(),
                code: Some(1),
                signal: None,
                detail: "Error: no network line two line three".into(),
            })
        );
        assert_eq!(
            state.check_error.unwrap().to_string(),
            "`brew outdated` failed (exit 1): Error: no network line two line three"
        );
        assert_eq!(state.packages.len(), 5, "the last good list stays");
        *lock(&runner.outdated) = ok("Not JSON");
        shared.refresh();
        wait_for("the bad JSON", || {
            shared.state().check_error.is_some_and(|error| {
                matches!(&error, CheckError::Unreadable(_))
                    && error.to_string().contains("no valid JSON")
            })
        });
        *lock(&runner.outdated) = Output {
            timed_out: true,
            ..Output::default()
        };
        shared.refresh();
        wait_for("the timeout", || {
            shared
                .state()
                .check_error
                .is_some_and(|error| error.to_string().contains("longer than 60 s"))
        });
    }

    fn times_logged(line: &str) -> usize {
        logged().iter().filter(|logged| *logged == line).count()
    }

    #[test]
    fn a_check_that_cannot_run_brew_keeps_the_cause_and_logs_the_raw_error_once() {
        capture_logs();
        for (kind, cause) in [
            (ErrorKind::PermissionDenied, Cause::NoPermission),
            (ErrorKind::NotFound, Cause::FileGone),
            (ErrorKind::ExecutableFileBusy, Cause::Busy),
            (ErrorKind::InvalidInput, Cause::Other),
        ] {
            let before = times_logged(&format!("Homebrew check: could not run brew: {RAW}"));
            let (shared, runner) = shared();
            *lock(&runner.read_error) = Some(kind);
            shared.check();
            let error = shared.state().check_error.expect("the check failed");
            let reason = RAW.to_string();
            assert_eq!(error, CheckError::Run(Fault { cause, reason }), "{kind:?}");
            assert_eq!(error.to_string(), format!("could not run brew: {RAW}"));
            shared.state();
            assert_eq!(
                times_logged(&format!("Homebrew check: {error}")),
                before + 1,
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_failed_check_logs_what_brew_said_and_why_its_answer_is_unreadable() {
        capture_logs();
        let (shared, runner) = shared();
        *lock(&runner.outdated) = Output {
            code: Some(71),
            stderr: "Error: only this test\n".into(),
            ..Output::default()
        };
        shared.check();
        let line = "Homebrew check: `brew outdated` failed (exit 71): Error: only this test";
        assert_eq!(times_logged(line), 1);
        *lock(&runner.outdated) = Output {
            signal: Some(71),
            ..Output::default()
        };
        shared.check();
        let line = "Homebrew check: `brew outdated` failed (signal 71)";
        assert_eq!(times_logged(line), 1);
        let error = shared.state().check_error.expect("ended by a signal");
        let shown = crate::ui::logic::check_error_text(&error);
        assert!(!shown.contains("71"), "the number is for the log: {shown}");
        *lock(&runner.outdated) = ok("{\"only this test\"");
        shared.check();
        let error = shared.state().check_error.expect("no JSON");
        assert!(matches!(error, CheckError::Unreadable(_)), "{error:?}");
        assert_eq!(times_logged(&format!("Homebrew check: {error}")), 1);
    }

    #[test]
    fn a_check_ended_by_the_stop_logs_no_failure() {
        capture_logs();
        let (shared, runner) = shared();
        *lock(&runner.outdated) = Output {
            code: Some(72),
            ..Output::default()
        };
        shared.halt.store(true, Ordering::SeqCst);
        shared.check();
        let line = "Homebrew check: `brew outdated` failed (exit 72)";
        assert_eq!(times_logged(line), 0);
    }

    #[test]
    fn a_failed_operation_keeps_the_cause_and_is_logged_once_unless_cancelled() {
        capture_logs();
        let ended = |name: &str, set: &dyn Fn(&FakeRunner), cancel: bool| {
            let (shared, runner) = shared();
            set(&runner);
            shared.start(upgrade(name)).unwrap();
            if cancel {
                shared.cancel();
            }
            shared.run_operation();
            shared.state().operation.unwrap()
        };
        let fails = |code| move |runner: &FakeRunner| *lock(&runner.code) = code;

        let operation = ended(
            "log-spawn",
            &|runner| *lock(&runner.stream_error) = Some(ErrorKind::PermissionDenied),
            false,
        );
        assert_eq!(
            operation.failure,
            Some(RunFailure::Spawn(Fault {
                cause: Cause::NoPermission,
                reason: RAW.into(),
            }))
        );
        assert_eq!(operation.transcript(), format!("Could not run brew: {RAW}"));
        let line = format!("brew upgrade --formula log-spawn: Could not run brew: {RAW}");
        assert_eq!(times_logged(&line), 1);

        ended("log-gone", &|runner| *lock(&runner.brew) = None, false);
        let line = "brew upgrade --formula log-gone: brew was not found.";
        assert_eq!(times_logged(line), 1);

        ended("log-exit", &fails(Some(1)), false);
        let line = "brew upgrade --formula log-exit: failed (exit 1)";
        assert_eq!(times_logged(line), 1);

        ended("log-signal", &fails(None), false);
        let line = "brew upgrade --formula log-signal: failed (a signal)";
        assert_eq!(times_logged(line), 1);

        let killed = |runner: &FakeRunner| {
            fails(None)(runner);
            *lock(&runner.signal) = Some(9);
        };
        let operation = ended("log-killed", &killed, false);
        let line = "brew upgrade --formula log-killed: failed (signal 9)";
        assert_eq!(times_logged(line), 1);
        assert_eq!(crate::ui::logic::result_text(&operation), "Failed");

        let operation = ended("log-cancelled", &fails(None), true);
        assert_eq!(operation.phase, Phase::Cancelled);
        ended("log-done", &fails(Some(0)), false);
        for quiet in ["log-cancelled", "log-done"] {
            assert!(!logged().iter().any(|line| line.contains(quiet)), "{quiet}");
        }
    }

    #[test]
    fn without_brew_the_state_is_missing_and_nothing_starts() {
        let (shared, runner) = shared();
        *lock(&runner.brew) = None;
        let _worker = Worker::start(shared.clone()).unwrap();
        wait_for("the lookup", || shared.state().brew == Brew::Missing);
        assert_eq!(shared.start(Action::Update), Err(Refusal::NotInstalled));
        shared.refresh();
        wait_for("the check", || !shared.state().checking);
        assert_eq!(shared.state().brew, Brew::Missing);
        assert!(lock(&runner.reads).is_empty(), "nothing was run");
        *lock(&runner.brew) = Some("/usr/local/bin/brew".into());
        shared.refresh();
        wait_for("brew installed meanwhile", || checked(&shared));
    }

    #[test]
    fn an_operation_streams_its_log_succeeds_and_reads_the_lists_again() {
        let (shared, runner) = shared();
        let _worker = Worker::start(shared.clone()).unwrap();
        shared.start(upgrade("fetcher")).unwrap();
        wait_for("the end", || {
            shared
                .state()
                .operation
                .is_some_and(|op| op.phase == Phase::Succeeded)
                && checked(&shared)
        });
        let operation = shared.state().operation.unwrap();
        assert_eq!(operation.log.text(), "==> Upgrading\ndone");
        assert!(operation.ended.is_some() && !operation.needs_terminal);
        assert_eq!(
            *lock(&runner.streams),
            [vec![
                "upgrade".to_string(),
                "--formula".into(),
                "fetcher".into()
            ]]
        );
        assert_eq!(lock(&runner.reads).len(), 2, "one check after the end");
        shared.dismiss();
        assert!(shared.state().operation.is_none());
    }

    #[test]
    fn a_failure_keeps_the_exit_code_and_spots_a_password_prompt() {
        let (shared, runner) = shared();
        *lock(&runner.lines) = vec![
            "==> Upgrading viewer-app".into(),
            "sudo: a terminal is required to read the password".into(),
        ];
        *lock(&runner.code) = Some(1);
        let _worker = Worker::start(shared.clone()).unwrap();
        shared
            .start(Action::Upgrade {
                name: "viewer-app".into(),
                kind: Kind::Cask,
            })
            .unwrap();
        wait_for("the failure", || {
            shared.state().operation.is_some_and(|op| !op.running())
        });
        let operation = shared.state().operation.unwrap();
        assert_eq!(operation.phase, Phase::Failed { code: Some(1) });
        assert!(operation.needs_terminal);
        assert_eq!(
            operation.action.terminal_command(),
            "brew upgrade --cask viewer-app"
        );
    }

    #[test]
    fn password_prompts_are_recognised_and_other_lines_are_not() {
        for line in [
            "sudo: a terminal is required to read the password; either use the -S option",
            "sudo: a password is required",
            "sudo: no tty present and no askpass program specified",
            "SUDO: A Terminal Is Required",
        ] {
            assert!(asks_for_password(line), "{line}");
        }
        for line in [
            "==> Pouring",
            "Password manager upgraded",
            "",
            "terminal-notifier 2.0",
        ] {
            assert!(!asks_for_password(line), "{line}");
        }
    }

    #[test]
    fn a_second_operation_or_a_check_is_refused_while_one_runs_and_cancel_ends_it() {
        let (shared, runner) = shared();
        let (_release, hold) = mpsc::channel();
        *lock(&runner.hold) = Some(hold);
        let _worker = Worker::start(shared.clone()).unwrap();
        shared.start(Action::UpgradeAll).unwrap();
        wait_for("the stream", || !lock(&runner.streams).is_empty());
        assert_eq!(shared.start(Action::Update), Err(Refusal::Busy));
        assert!(!shared.refresh(), "no check during an operation");
        assert!(shared.state().operation.unwrap().running());
        shared.dismiss();
        assert!(shared.state().operation.is_some(), "a running card stays");
        shared.cancel();
        wait_for("the cancel", || {
            shared
                .state()
                .operation
                .is_some_and(|op| op.phase == Phase::Cancelled)
        });
        assert!(runner.cancelled.load(Ordering::SeqCst));
        wait_for("the check after it", || checked(&shared));
        assert_eq!(lock(&runner.streams).len(), 1, "the refused one never ran");
        shared.start(Action::Update).unwrap();
        wait_for("the next one", || lock(&runner.streams).len() == 2);
        assert_eq!(lock(&runner.streams)[1], ["update"]);
    }

    #[test]
    fn an_operation_is_refused_while_a_check_runs_and_bad_or_pinned_names_never_run() {
        let (shared, runner) = shared();
        assert!(shared.refresh(), "asked; no worker yet, so it stays asked");
        assert_eq!(shared.start(Action::Update), Err(Refusal::Busy));
        assert!(!shared.refresh(), "asked once");
        let _worker = Worker::start(shared.clone()).unwrap();
        wait_for("the check", || checked(&shared));
        for bad in ["-v", "a b", "x;y", ""] {
            assert_eq!(
                shared.start(upgrade(bad)),
                Err(Refusal::BadName(bad.into())),
                "{bad:?}"
            );
        }
        assert_eq!(
            shared.start(upgrade("lang@3")),
            Err(Refusal::Pinned("lang@3".into()))
        );
        assert!(lock(&runner.streams).is_empty());
        assert!(shared.state().operation.is_none());
    }

    #[test]
    fn a_show_reads_unless_a_read_just_ended_or_one_runs() {
        let (shared, runner) = shared();
        let _worker = Worker::start(shared.clone()).unwrap();
        assert!(shared.shown(), "nothing read yet");
        assert!(!shared.shown(), "a second surface while the check runs");
        wait_for("the check", || checked(&shared));
        assert!(!shared.shown(), "the popover right after the window");
        thread::sleep(Duration::from_millis(30));
        assert_eq!(lock(&runner.reads).len(), 2, "one check, two reads");
        lock(&shared.inner).last_attempt = Some(Stamp {
            wall: SystemTime::now() - SHOW_FRESH,
            mono: Instant::now(),
        });
        assert!(
            shared.shown(),
            "shown again later: installed outside Toolcrab since"
        );
        wait_for("the second check", || checked(&shared));
        assert_eq!(lock(&runner.reads).len(), 4);
        let (_release, hold) = mpsc::channel();
        *lock(&runner.hold) = Some(hold);
        shared.start(Action::UpgradeAll).unwrap();
        lock(&shared.inner).last_attempt = None;
        assert!(!shared.shown(), "no check during an operation");
    }

    #[test]
    fn a_show_is_stale_from_the_fresh_window_on_by_either_clock() {
        let start = Stamp::now();
        let ms = Duration::from_millis(1);
        let awake = |d: Duration| start.later(d, d);
        assert!(stale_on_show(None, start), "never read");
        assert!(!stale_on_show(Some(start), start), "just read");
        assert!(!stale_on_show(Some(start), awake(SHOW_FRESH - ms)));
        assert!(stale_on_show(Some(start), awake(SHOW_FRESH)), "exactly");
        assert!(stale_on_show(Some(start), awake(SHOW_FRESH + ms)));
        assert!(
            stale_on_show(Some(start), start.later(Duration::ZERO, SHOW_FRESH)),
            "the machine slept: only the wall clock moved"
        );
        assert!(
            !stale_on_show(Some(awake(SHOW_FRESH)), start),
            "a clock before the read is fresh"
        );
    }

    #[test]
    fn stopping_the_worker_cancels_the_operation_and_forgets_the_lists() {
        let (shared, runner) = shared();
        let (_release, hold) = mpsc::channel();
        *lock(&runner.hold) = Some(hold);
        let worker = Worker::start(shared.clone()).unwrap();
        shared.set_interval(interval_from_hours(6));
        shared.start(Action::UpgradeAll).unwrap();
        wait_for("the stream", || !lock(&runner.streams).is_empty());
        drop(worker);
        assert!(runner.cancelled.load(Ordering::SeqCst));
        let state = shared.state();
        assert!(state.operation.is_none() && state.packages.is_empty() && !state.checking);
        assert_eq!(state.brew, Brew::Unknown);
    }

    #[test]
    fn stopping_during_a_slow_read_returns_at_once_and_reads_nothing_more() {
        let (shared, runner) = shared();
        let (release, hold) = mpsc::channel();
        *lock(&runner.read_hold) = Some(hold);
        let worker = Worker::start(shared.clone()).unwrap();
        shared.refresh();
        wait_for("the read", || !lock(&runner.reads).is_empty());
        // A stop that waits for the read still ends, two seconds later, and fails below.
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(2));
            let _ = release.send(());
        });
        let started = Instant::now();
        drop(worker);
        let took = started.elapsed();
        assert!(took < Duration::from_secs(1), "stop took {took:?}");
        thread::sleep(Duration::from_millis(30));
        assert_eq!(
            lock(&runner.reads).len(),
            1,
            "the installed list is not read"
        );
        let state = shared.state();
        assert!(!state.checking && state.packages.is_empty() && state.check_error.is_none());
    }

    #[test]
    fn the_command_texts_of_the_check_errors_are_unchanged() {
        let failed = |code, detail: &str| CheckError::Failed {
            command: "outdated".into(),
            code,
            signal: None,
            detail: detail.into(),
        };
        for (error, text) in [
            (
                CheckError::Run(Fault::other("no such file")),
                "could not run brew: no such file",
            ),
            (
                CheckError::TimedOut {
                    command: "info".into(),
                    seconds: 60,
                },
                "`brew info` took longer than 60 s",
            ),
            (failed(Some(1), ""), "`brew outdated` failed (exit 1)"),
            (
                failed(Some(2), "Error: x"),
                "`brew outdated` failed (exit 2): Error: x",
            ),
            (failed(None, ""), "`brew outdated` failed (a signal)"),
            (
                failed(None, "killed"),
                "`brew outdated` failed (a signal): killed",
            ),
            (
                CheckError::Unreadable("`brew info` printed no valid JSON: eof".into()),
                "`brew info` printed no valid JSON: eof",
            ),
        ] {
            assert_eq!(error.to_string(), text);
        }
    }
}
