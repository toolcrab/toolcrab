//! The update service: one worker thread, `toolcrab-update`, driven by [`machine::step`]. It checks
//! the release list on a timer and when asked, downloads and checks the release file, prepares the
//! install for this system and starts it. It reaches the world only through
//! [`toolcrab_fetch::Http`] and [`System`]; an [`Install::Unmanaged`] copy makes no request at all.

mod stoppable;
mod system;

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use toolcrab_fetch::{DownloadError, Http};

pub use system::{
    FileId, RealSystem, Saved, SavedAsset, SavedRelease, Snooze, System, load_file, save_file,
    writable,
};

use stoppable::Stoppable;

use crate::bundle::{self, Refusal, SwapError};
use crate::install::{self, Arch, Install, MacApp, PageReason, Plan, ProgramFacts, SUMS_NAME};
use crate::machine::{self, Event, Notice, Record, State};
use crate::notes::{self, Line};
use crate::release::{self, Release};
use crate::sums;
use crate::version::Version;

/// The first timed check waits this long after the start (seconds).
pub const FIRST_CHECK_DELAY: u64 = 30;
/// A failed check is tried again this long after it (seconds), instead of a full interval.
pub const RETRY_AFTER: u64 = 3600;
/// "Later" hides the offer this long (seconds).
pub const SNOOZE: u64 = 24 * 3600;
/// A rate limit is waited out at most this long (seconds).
pub const MAX_WAIT: u64 = 24 * 3600;
/// The worker looks at the wall clock at least this often (seconds): its waits do not run
/// while the computer sleeps.
const RECHECK: u64 = 60;
/// The argument the replaced AppImage or macOS app is started with after an update.
pub const AFTER_UPDATE_ARG: &str = "--after-update";
/// The Windows installer's log, in [`System::updates_dir`].
pub const INSTALL_LOG: &str = "install.log";
/// A new AppImage waits for the restart beside the running one as `<this><release file>`, its
/// download as that plus `.part`; a new macOS app waits unpacked in the folder
/// `<this><release file without .zip>` beside the installed one. Entries with this prefix are
/// removed at the start, but for [`bundle::SHARED_HIDDEN_NAME`].
pub const PREPARED_PREFIX: &str = ".toolcrab-update-";

/// Where the releases are listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// Without a trailing `/`, e.g. `https://api.github.com`.
    pub api_base: String,
    /// `owner/name`.
    pub repo: &'static str,
}

impl Default for Source {
    fn default() -> Self {
        Self {
            api_base: "https://api.github.com".into(),
            repo: "toolcrab/toolcrab",
        }
    }
}

impl Source {
    /// The release list: the ten newest.
    pub fn list_url(&self) -> String {
        format!(
            "{}/repos/{}/releases?per_page=10",
            self.api_base.trim_end_matches('/'),
            self.repo
        )
    }
}

/// The `update.*` settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// Timed checks run.
    pub check: bool,
    /// Hours between timed checks (kept in 1..=168).
    pub every_hours: u32,
    /// An offer is downloaded and prepared without asking; the restart is still asked.
    pub automatic: bool,
}

/// What the user asks of the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    CheckNow,
    /// Download and prepare the offered version.
    Install,
    /// Stop the download.
    Cancel,
    /// Hide the offer for [`SNOOZE`].
    Later,
    /// Never offer this version.
    Skip,
    /// Start the prepared version; the caller quits once the state is [`State::Installing`], which
    /// is published only after the new version or its installer has started.
    Restart,
}

/// What the worker receives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Message {
    Request(Request),
    Settings(Settings),
}

/// The log line of what a check or a download ended with: `update: checked, running 0.1.2,
/// latest 0.1.3, mac app`, `update: check failed: Offline`, `update: downloaded`.
pub fn outcome_line(
    event: &Event,
    running: &Version,
    install: &Install,
    error: Option<Failure>,
) -> String {
    let install = match install {
        Install::WindowsInstaller => "windows installer",
        Install::AppImage(_) => "appimage",
        Install::Deb => "deb package",
        Install::MacApp(_) => "mac app",
        Install::Unmanaged => "unmanaged",
    };
    let why = error.map_or("unknown".to_string(), |failure| format!("{failure:?}"));
    match event {
        Event::Checked { offer, .. } => {
            let latest = offer
                .as_ref()
                .map_or("none newer".to_string(), Version::to_string);
            format!("update: checked, running {running}, latest {latest}, {install}")
        }
        Event::CheckFailed => format!("update: check failed: {why}"),
        Event::Downloaded => "update: downloaded".to_string(),
        Event::DownloadFailed => format!("update: download failed: {why}"),
        Event::Cancel => "update: download cancelled".to_string(),
        other => format!("update: {other:?}"),
    }
}

/// Why the last check, download or start failed. Carries no text from the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// No connection, or it broke.
    Offline,
    /// The server's rate limit; the next timed check waits until `until` (Unix seconds).
    RateLimited { until: u64 },
    /// The server answered with this HTTP status.
    Server(u16),
    /// The answer is not a release list.
    BadList,
    /// `SHA256SUMS` cannot be read.
    BadSums,
    /// `SHA256SUMS` does not list the release file.
    NotInSums,
    /// The downloaded file has another size or SHA-256 than announced, or is gone; it was
    /// removed.
    Damaged,
    /// Writing, unpacking or putting in place the download failed.
    Disk,
    /// The AppImage's content changed since Toolcrab started, or it cannot be read; it was left as
    /// it is.
    FileChanged,
    /// The new version or its installer could not be started.
    StartFailed,
    /// The new macOS app is not our signed, notarised app of the offered version; it was
    /// removed.
    Unverified,
    /// The installed macOS app could not be swapped for the new one and was left as it is.
    NotReplaced,
    /// The new macOS app could not be put in place and the installed one not back: nothing is at
    /// its place, it is in the same folder under a hidden name ([`bundle::stranded_at`]).
    Stranded,
}

/// The release on offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub version: Version,
    pub notes: Vec<Line>,
    pub page_url: String,
}

/// What the UI and the commands see; cheap to clone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// [`State::Downloading`] carries the progress.
    pub state: State,
    /// Set in the states that carry the offered version (available, downloading, ready,
    /// download failed, installing).
    pub offer: Option<Arc<Offer>>,
    /// The update can only open the release page, and why; [`Request::Install`] does nothing.
    pub page_only: Option<PageReason>,
    /// The user asked to be reminded later and that time has not come.
    pub snoozed: bool,
    /// Unix seconds.
    pub last_check: Option<u64>,
    pub error: Option<Failure>,
    /// The latest notice, numbered from 1, so each is shown once.
    pub notice: Option<(u64, Notice)>,
}

pub type OnChange = Arc<dyn Fn() + Send + Sync>;

/// What the service is given at the start.
pub struct Config {
    pub facts: ProgramFacts,
    pub running: Version,
    pub arch: Arch,
    pub source: Source,
    pub settings: Settings,
    /// This process was started with [`AFTER_UPDATE_ARG`].
    pub after_update: bool,
}

struct Shared {
    status: Mutex<Status>,
    on_change: OnChange,
    /// Cancels asked for that the worker has not handled yet. Its lock is held while the cancel
    /// flag changes with a request, so the flag always fits the last one sent.
    cancels: Mutex<usize>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Shared {
    fn set(&self, status: Status) {
        {
            let mut current = lock(&self.status);
            if *current == status {
                return;
            }
            *current = status;
        }
        (self.on_change)();
    }

    fn progress(&self, version: &Version, done: u64, total: u64) {
        let mut status = lock(&self.status).clone();
        status.state = State::Downloading {
            version: version.clone(),
            done,
            total,
        };
        self.set(status);
    }
}

/// A checked download and what it was checked against.
struct Prepared {
    path: PathBuf,
    bytes: u64,
    /// Lowercase hex.
    sha256: String,
}

/// The worker's state and logic; runs on the worker thread (or a test's).
struct Core {
    install: Install,
    running: Version,
    arch: Arch,
    list_url: String,
    settings: Settings,
    after_update: bool,
    http: Arc<dyn Http + Send + Sync>,
    system: Box<dyn System>,
    shared: Arc<Shared>,
    cancel: Arc<AtomicBool>,
    machine: State,
    saved: Saved,
    chosen: Option<Release>,
    offer: Option<Arc<Offer>>,
    page_only: Option<PageReason>,
    started: u64,
    retry_at: Option<u64>,
    /// The AppImage as it was at the start.
    appimage_id: Option<FileId>,
    /// What a cancel of the running download removes: its `.part`, the finished file and, on
    /// macOS, the folder it is unpacked into. Any of them may be missing.
    leftovers: Vec<PathBuf>,
    /// The checked download: the installer, the new AppImage waiting beside the old one, or the new
    /// macOS app in the folder it was unpacked into.
    ready: Option<Prepared>,
    error: Option<Failure>,
    notices: u64,
    notice: Option<(u64, Notice)>,
}

impl Core {
    fn new(
        config: Config,
        http: Box<dyn Http + Send + Sync>,
        system: Box<dyn System>,
        shared: Arc<Shared>,
        cancel: Arc<AtomicBool>,
    ) -> Self {
        let install = install::kind(&config.facts);
        let unmanaged = install == Install::Unmanaged;
        let saved = if unmanaged {
            Saved::default()
        } else {
            system.load()
        };
        let appimage_id = match &install {
            Install::AppImage(path) => system.identity(path),
            _ => None,
        };
        let started = system.now();
        let mut core = Self {
            install,
            running: config.running,
            arch: config.arch,
            list_url: config.source.list_url(),
            settings: config.settings,
            after_update: config.after_update,
            http: http.into(),
            system,
            shared,
            cancel,
            machine: State::Idle,
            saved,
            chosen: None,
            offer: None,
            page_only: unmanaged.then_some(PageReason::Manual),
            started,
            retry_at: None,
            appimage_id,
            leftovers: Vec::new(),
            ready: None,
            error: None,
            notices: 0,
            notice: None,
        };
        let cached = core.saved.release.as_ref().and_then(SavedRelease::release);
        core.set_chosen(cached);
        core
    }

    fn unmanaged(&self) -> bool {
        self.install == Install::Unmanaged
    }

    /// Settles a pending update and removes what earlier runs left behind.
    ///
    /// Decision record: `docs/adr/0119-stranded-app-never-deleted.md`.
    fn start(&mut self) {
        if self.unmanaged() {
            self.publish();
            return;
        }
        let pending = self.saved.pending.as_deref().and_then(Version::parse);
        let by_older_release = !self.saved.own_hidden_name;
        let updated = match pending {
            Some(version) => {
                self.machine = State::Pending { version };
                self.feed(Event::Started {
                    running: self.running.clone(),
                });
                matches!(self.machine, State::Updated { .. })
            }
            None => false,
        };
        let updates = self.system.updates_dir();
        let mut keep = vec![];
        if !updated {
            keep.push(INSTALL_LOG.to_string());
            match self.chosen.as_ref().map(|release| self.plan(release)) {
                Some(
                    Plan::RunInstaller {
                        installer: file, ..
                    }
                    | Plan::ReplaceBundle { file, .. },
                ) => {
                    keep.push(part_name(&file.name));
                    keep.push(file.name);
                }
                Some(Plan::ReplaceFile { file, .. }) => {
                    keep.push(part_name(&prepared_name(&file.name)));
                }
                _ => {}
            }
        }
        let kept = |name: &OsStr| keep.iter().any(|keep| name == keep.as_str());
        clean(&updates, |name| !kept(name));
        if let Install::AppImage(target)
        | Install::MacApp(MacApp {
            bundle: target,
            in_place: true,
        }) = &self.install
            && let Some(dir) = target.parent()
        {
            clean(dir, |name| is_prepared(name) && !kept(name));
            if matches!(self.install, Install::MacApp(_)) {
                bundle::clear_leftover(target);
                if updated && self.after_update && by_older_release {
                    clean(dir, |name| name == bundle::SHARED_HIDDEN_NAME);
                }
            }
        }
        self.publish();
    }

    fn set_chosen(&mut self, release: Option<Release>) {
        self.page_only = match &release {
            Some(release) => match self.plan(release) {
                Plan::OpenPage { reason, .. } => Some(reason),
                _ => None,
            },
            None if self.unmanaged() => Some(PageReason::Manual),
            None => None,
        };
        self.offer = release.as_ref().map(|release| {
            Arc::new(Offer {
                version: release.version.clone(),
                notes: notes::lines(&release.notes),
                page_url: release.page_url.clone(),
            })
        });
        self.saved.release = release.as_ref().map(|release| {
            let file = install::asset_name(&self.install, &release.version, self.arch);
            let mut keep = vec![SUMS_NAME];
            keep.extend(file.as_deref());
            SavedRelease::of(release, &keep)
        });
        self.chosen = release;
    }

    fn plan(&self, release: &Release) -> Plan {
        let writable = match &self.install {
            Install::AppImage(path) => path.parent().is_some_and(|dir| self.system.writable(dir)),
            _ => true,
        };
        install::plan(&self.install, release, self.arch, writable)
    }

    fn request(&mut self, request: Request) {
        if self.unmanaged() {
            return;
        }
        match request {
            Request::CheckNow => self.feed(Event::CheckAsked),
            Request::Install if self.page_only.is_none() => self.feed(Event::InstallAsked),
            Request::Install => {}
            Request::Cancel => {
                self.feed(Event::Cancel);
                let mut cancels = lock(&self.shared.cancels);
                *cancels = cancels.saturating_sub(1);
                if *cancels == 0 {
                    self.cancel.store(false, Ordering::SeqCst);
                }
            }
            Request::Later => self.feed(Event::Later),
            Request::Skip => self.feed(Event::Skip),
            Request::Restart => self.feed(Event::RestartAsked),
        }
        self.publish();
    }

    fn set_settings(&mut self, settings: Settings) {
        self.settings = settings;
    }

    /// Runs a timed check when one is due.
    fn tick(&mut self) {
        if self.unmanaged() {
            return;
        }
        let now = self.system.now();
        if self.timed_due(now) {
            self.feed(Event::TimerDue);
        }
        self.publish();
    }

    fn timed_due(&self, now: u64) -> bool {
        let waited = now < self.started || now - self.started >= FIRST_CHECK_DELAY;
        if !self.settings.check || !waited {
            return false;
        }
        match self.retry_at {
            Some(at) => now >= at || at - now > MAX_WAIT,
            None => machine::due(
                self.saved.last_check,
                now,
                self.settings.check,
                self.settings.every_hours,
            ),
        }
    }

    /// How long the worker may wait for a message before [`Core::tick`] (`None`: until one comes).
    fn wait_secs(&self) -> Option<u64> {
        if self.unmanaged() || !self.settings.check {
            return None;
        }
        let first = (self.started + FIRST_CHECK_DELAY).saturating_sub(self.system.now());
        Some(if first == 0 {
            RECHECK
        } else {
            first.min(RECHECK)
        })
    }

    fn feed(&mut self, event: Event) {
        let mut events = VecDeque::from([event]);
        while let Some(event) = events.pop_front() {
            let (state, effects) = machine::step(self.machine.clone(), event);
            self.machine = state;
            self.publish();
            for effect in effects {
                events.extend(self.apply(effect));
            }
        }
    }

    fn apply(&mut self, effect: machine::Effect) -> Option<Event> {
        use machine::Effect;
        match effect {
            Effect::StartCheck => {
                log::info!("update: checking");
                let event = self.check();
                log::info!(
                    "{}",
                    outcome_line(&event, &self.running, &self.install, self.error)
                );
                Some(event)
            }
            Effect::StartDownload { version } => {
                log::info!("update: downloading {version}");
                let event = self.download(&version);
                log::info!(
                    "{}",
                    outcome_line(&event, &self.running, &self.install, self.error)
                );
                Some(event)
            }
            Effect::Cancel => {
                for path in self.leftovers.drain(..) {
                    let _ = fs::remove_file(&path).or_else(|_| fs::remove_dir_all(&path));
                }
                None
            }
            Effect::Persist(record) => {
                self.persist(record);
                None
            }
            Effect::RunPlan { version } => self.run_plan(&version),
            Effect::Notify(notice) => {
                let hidden = matches!(&notice, Notice::Available(version) if self.snoozed(version));
                if !hidden {
                    self.notices += 1;
                    self.notice = Some((self.notices, notice));
                }
                None
            }
        }
    }

    fn persist(&mut self, record: Record) {
        let now = self.system.now();
        match record {
            Record::LastCheck => self.saved.last_check = Some(now),
            Record::Skipped(version) => self.saved.skipped = Some(version.to_string()),
            Record::Snoozed(version) => {
                self.saved.snoozed = Some(Snooze {
                    version: version.to_string(),
                    until: now.saturating_add(SNOOZE),
                })
            }
            Record::Pending(version) => {
                self.saved.pending = Some(version.to_string());
                self.saved.own_hidden_name = true;
            }
            Record::PendingCleared => {
                self.saved.pending = None;
                self.saved.own_hidden_name = false;
            }
        }
        self.system.save(&self.saved);
    }

    /// `version` is snoozed now. A clock set back keeps it snoozed for at most [`SNOOZE`] from the
    /// moment that is noticed.
    fn snoozed(&mut self, version: &Version) -> bool {
        let now = self.system.now();
        let Some(snooze) = self.saved.snoozed.as_mut() else {
            return false;
        };
        if Version::parse(&snooze.version).as_ref() != Some(version) || now >= snooze.until {
            return false;
        }
        if snooze.until - now > SNOOZE {
            snooze.until = now + SNOOZE;
            self.system.save(&self.saved);
        }
        true
    }

    fn fail(&mut self, failure: Failure, retry_at: u64) -> Event {
        self.error = Some(failure);
        self.retry_at = Some(retry_at);
        Event::CheckFailed
    }

    /// Asks for the release list and chooses the offer.
    fn check(&mut self) -> Event {
        let running = self.running.to_string();
        let etag = self
            .saved
            .etag
            .clone()
            .filter(|_| self.saved.checked_on.as_deref() == Some(running.as_str()));
        let answer = self.http.get_text(&self.list_url, etag.as_deref());
        let now = self.system.now();
        let retry = now.saturating_add(RETRY_AFTER);
        let answer = match answer {
            Ok(answer) => answer,
            Err(_) => return self.fail(Failure::Offline, retry),
        };
        let releases = match answer.status {
            304 => self.chosen.clone().into_iter().collect(),
            200 => match release::parse(&answer.body) {
                Ok(releases) => {
                    self.saved.etag = answer.etag;
                    self.saved.checked_on = Some(running);
                    releases
                }
                Err(_) => return self.fail(Failure::BadList, retry),
            },
            403 | 429 => match answer.rate_reset.filter(|&reset| reset > now) {
                Some(reset) => {
                    let until = reset.min(now.saturating_add(MAX_WAIT));
                    return self.fail(Failure::RateLimited { until }, until);
                }
                None => return self.fail(Failure::Server(answer.status), retry),
            },
            status => return self.fail(Failure::Server(status), retry),
        };
        self.retry_at = None;
        self.error = None;
        let skipped = self.saved.skipped.as_deref().and_then(Version::parse);
        let chosen = release::choose(&self.running, &releases, skipped.as_ref()).cloned();
        if answer.status == 200 || chosen.is_none() {
            self.set_chosen(chosen.clone());
        }
        let offer = chosen.map(|release| release.version);
        let automatic = self.settings.automatic && self.page_only.is_none();
        Event::Checked { offer, automatic }
    }

    fn download(&mut self, version: &Version) -> Event {
        self.error = None;
        self.ready = None;
        self.leftovers.clear();
        let http = Stoppable::new(self.http.clone(), self.cancel.clone());
        let prepared = self.prepare(version, &http);
        self.settle(prepared, &http)
    }

    /// Ends the download that [`Core::prepare`] ran with `http`. The last look for a cancel, for
    /// every kind of install: one that comes later finds the update [`State::Ready`].
    fn settle(
        &mut self,
        prepared: Result<Option<Prepared>, Option<Failure>>,
        http: &Stoppable,
    ) -> Event {
        if http.stopped() {
            return Event::Cancel;
        }
        match prepared {
            Ok(Some(prepared)) => {
                self.ready = Some(prepared);
                Event::Downloaded
            }
            Ok(None) => Event::Cancel,
            Err(failure) => {
                self.error = failure;
                Event::DownloadFailed
            }
        }
    }

    /// Downloads and checks the file of `version`; for an app bundle also unpacks it. `None`
    /// when a cancel ended it, `Err(None)` when there is nothing to download.
    fn prepare(
        &mut self,
        version: &Version,
        http: &Stoppable,
    ) -> Result<Option<Prepared>, Option<Failure>> {
        let release = self
            .chosen
            .clone()
            .filter(|r| r.version == *version)
            .ok_or(None)?;
        let plan = self.plan(&release);
        let (file, sums, dir, name) = match &plan {
            Plan::RunInstaller {
                installer: file,
                sums,
            }
            | Plan::ReplaceBundle { file, sums, .. } => {
                let dir = self.system.updates_dir();
                let part = part_name(&file.name);
                clean(&dir, |entry| {
                    ![INSTALL_LOG, file.name.as_str(), part.as_str()]
                        .iter()
                        .any(|keep| entry == *keep)
                });
                (file, sums, dir, file.name.clone())
            }
            Plan::ReplaceFile { target, file, sums } => {
                let dir = target.parent().unwrap_or(Path::new(".")).to_path_buf();
                let name = prepared_name(&file.name);
                let part = part_name(&name);
                clean(&dir, |entry| is_prepared(entry) && entry != part.as_str());
                (file, sums, dir, name)
            }
            Plan::OpenPage { reason, .. } => {
                self.page_only = Some(*reason);
                return Err(None);
            }
        };
        self.leftovers = vec![dir.join(part_name(&name)), dir.join(&name)];
        let sha256 = sha256_of(http, &sums.url, &file.name)?;
        let shared = &self.shared;
        let result = toolcrab_fetch::download(
            &toolcrab_fetch::File {
                name: &name,
                bytes: file.size,
                sha256: &sha256,
                url: &file.url,
            },
            &dir,
            http,
            &self.cancel,
            &|done, total| shared.progress(version, done, total),
        );
        let mut path = match result {
            Ok(path) => path,
            Err(DownloadError::Cancelled) => return Ok(None),
            Err(DownloadError::Network(_)) => return Err(Some(Failure::Offline)),
            Err(DownloadError::Http(status)) => return Err(Some(Failure::Server(status))),
            Err(DownloadError::Disk(_)) => return Err(Some(Failure::Disk)),
            Err(DownloadError::Corrupt) => return Err(Some(Failure::Damaged)),
        };
        if let Plan::ReplaceFile { target, .. } = &plan
            && let Err(failure) = copy_mode(target, &path)
        {
            let _ = fs::remove_file(&path);
            return Err(Some(failure));
        }
        if let Plan::ReplaceBundle { target, file, .. } = &plan {
            self.leftovers.extend(staging_dir(target, &file.name));
            let staged = self.stage(&path, target, &file.name, version, http);
            let _ = fs::remove_file(&path);
            match staged? {
                Some(app) => path = app,
                None => return Ok(None),
            }
        }
        Ok(Some(Prepared {
            path,
            bytes: file.size,
            sha256,
        }))
    }

    /// Unpacks the checked zip beside the app bundle `target` into a fresh folder and checks the
    /// new bundle ([`bundle::check`]); the path of the new bundle, `None` when `http` was stopped
    /// before the check. A failure removes the folder; after a stop the cancel does.
    fn stage(
        &self,
        zip: &Path,
        target: &Path,
        zip_name: &str,
        version: &Version,
        http: &Stoppable,
    ) -> Result<Option<PathBuf>, Failure> {
        if http.stopped() {
            return Ok(None);
        }
        let dir = staging_dir(target, zip_name).ok_or(Failure::Disk)?;
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).map_err(|_| Failure::Disk)?;
        let tools = self.system.tools();
        let checked = bundle::unpack(tools, zip, &dir).and_then(|app| {
            if http.stopped() {
                return Ok(None);
            }
            bundle::check(tools, &app, version)?;
            Ok(Some(app))
        });
        checked.map_err(|refusal| {
            log::warn!("update: the new app of {version} is refused: {refusal:?}");
            let _ = fs::remove_dir_all(&dir);
            match refusal {
                Refusal::Unpack => Failure::Disk,
                _ => Failure::Unverified,
            }
        })
    }

    /// Checks the unpacked bundle `new` again and swaps it in for `target`, then removes the
    /// folder it was unpacked in; the old bundle stays beside `target` until the next start
    /// removes it. After [`Failure::Stranded`] nothing is removed, and a later call puts `new` in
    /// the empty place.
    fn replace_bundle(&self, new: &Path, target: &Path, version: &Version) -> Result<(), Failure> {
        let swapped = match bundle::check(self.system.tools(), new, version) {
            Err(refusal) => {
                log::warn!("update: the new app of {version} is refused: {refusal:?}");
                Err(Failure::Unverified)
            }
            Ok(()) => {
                let mut rename = |from: &Path, to: &Path| self.system.rename(from, to);
                match bundle::put_in_place(new, target, &mut rename) {
                    Err(SwapError::Stranded) => return Err(Failure::Stranded),
                    swapped => swapped.map_err(|_| Failure::NotReplaced),
                }
            }
        };
        if let Some(stage) = new.parent() {
            let _ = fs::remove_dir_all(stage);
        }
        swapped
    }

    /// Puts the prepared AppImage in place of `target`, unless the content of `target` changed since
    /// the start or the prepared file no longer has the checked size and hash.
    ///
    /// Decision record: `docs/adr/0120-appimage-identity-content-hash.md`.
    fn replace(&self, new: &Prepared, target: &Path) -> Result<(), Failure> {
        if !toolcrab_fetch::matches(&new.path, new.bytes, &new.sha256) {
            return Err(Failure::Damaged);
        }
        let now = self.system.identity(target);
        if now.is_none() || now != self.appimage_id {
            return Err(Failure::FileChanged);
        }
        self.system
            .rename(&new.path, target)
            .map_err(|_| Failure::Disk)
    }

    fn run_plan(&mut self, version: &Version) -> Option<Event> {
        let ready = self.ready.take();
        let plan = self
            .chosen
            .clone()
            .filter(|release| release.version == *version)
            .map(|release| self.plan(&release));
        let result = match (&plan, &ready) {
            (Some(plan), Some(ready)) => self.finish(plan, ready, version),
            _ => Err(Failure::StartFailed),
        };
        match result {
            Ok(()) => Some(Event::Launched),
            Err(failure) => {
                log::warn!("update: cannot install {version}: {failure:?}");
                self.error = Some(failure);
                Some(Event::RunFailed)
            }
        }
    }

    /// Puts a prepared AppImage or app bundle in place (removing it when that fails), then
    /// starts the result.
    fn finish(&self, plan: &Plan, ready: &Prepared, version: &Version) -> Result<(), Failure> {
        if let Plan::ReplaceFile { target, .. } = plan
            && let Err(failure) = self.replace(ready, target)
        {
            let _ = fs::remove_file(&ready.path);
            return Err(failure);
        }
        if let Plan::ReplaceBundle { target, .. } = plan {
            self.replace_bundle(&ready.path, target, version)?;
        }
        let (program, args) =
            launch(plan, &ready.path, &self.system.updates_dir()).ok_or(Failure::StartFailed)?;
        let started = self.system.spawn_detached(&program, &args);
        match &started {
            Ok(()) => log::info!("update: started {}", program.display()),
            Err(error) => log::error!("update: cannot start {}: {error}", program.display()),
        }
        started.map_err(|_| Failure::StartFailed)
    }

    fn publish(&mut self) {
        let offer = match &self.machine {
            State::Available { version }
            | State::Downloading { version, .. }
            | State::Ready { version }
            | State::DownloadFailed { version }
            | State::Installing { version } => {
                self.offer.clone().filter(|offer| offer.version == *version)
            }
            _ => None,
        };
        let snoozed = match &offer {
            Some(offer) => {
                let version = offer.version.clone();
                self.snoozed(&version)
            }
            None => false,
        };
        let status = Status {
            state: self.machine.clone(),
            offer,
            page_only: self.page_only,
            snoozed,
            last_check: self.saved.last_check,
            error: self.error,
            notice: self.notice.clone(),
        };
        self.shared.set(status);
    }
}

/// The SHA-256 that `SHA256SUMS` at `url` lists for `name`, in lowercase hex. The list is trusted
/// as the server sends it: it carries no signature.
///
/// Decision record: `docs/adr/0112-known-limit-update-list-unsigned.md`.
fn sha256_of(http: &dyn Http, url: &str, name: &str) -> Result<String, Failure> {
    let answer = http.get_text(url, None).map_err(|_| Failure::Offline)?;
    if answer.status != 200 {
        return Err(Failure::Server(answer.status));
    }
    let list = sums::parse(&answer.body).map_err(|_| Failure::BadSums)?;
    let hash = list.get(name).ok_or(Failure::NotInSums)?;
    Ok(hash.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn part_name(name: &str) -> String {
    format!("{name}.part")
}

/// The name of the new AppImage `file` while it waits beside the running one.
fn prepared_name(file: &str) -> String {
    format!("{PREPARED_PREFIX}{file}")
}

/// The folder the new app bundle of `zip_name` is unpacked into, beside the app `target`.
fn staging_dir(target: &Path, zip_name: &str) -> Option<PathBuf> {
    let stem = zip_name.strip_suffix(".zip").unwrap_or(zip_name);
    Some(target.parent()?.join(prepared_name(stem)))
}

/// Whether an entry with this `name` beside the app is one that an update or a move prepared: a
/// download or a new app that was never in place, see [`PREPARED_PREFIX`].
pub fn is_prepared(name: &OsStr) -> bool {
    name != bundle::SHARED_HIDDEN_NAME
        && name
            .to_str()
            .is_some_and(|name| name.starts_with(PREPARED_PREFIX))
}

/// Gives `new` the mode of `old`.
fn copy_mode(old: &Path, new: &Path) -> Result<(), Failure> {
    let permissions = fs::metadata(old).map_err(|_| Failure::Disk)?.permissions();
    fs::set_permissions(new, permissions).map_err(|_| Failure::Disk)
}

/// Removes every entry of `dir` whose name `remove` picks; a missing `dir` is fine.
fn clean(dir: &Path, remove: impl Fn(&OsStr) -> bool) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if !remove(&entry.file_name()) {
            continue;
        }
        let path = entry.path();
        let removed = match entry.file_type() {
            Ok(kind) if kind.is_dir() => fs::remove_dir_all(&path),
            _ => fs::remove_file(&path),
        };
        if let Err(error) = removed
            && error.kind() != io::ErrorKind::NotFound
        {
            log::warn!("update: cannot remove {}: {error}", path.display());
        }
    }
}

/// The program and arguments that finish `plan` once its file is at `downloaded`: the
/// installer, silent, starting the new version after it; the replaced AppImage; or `open` for
/// the swapped app bundle (Launch Services starts it as an app). `None` for a plan that only
/// opens the page.
pub fn launch(plan: &Plan, downloaded: &Path, updates: &Path) -> Option<(PathBuf, Vec<OsString>)> {
    match plan {
        Plan::RunInstaller { .. } => {
            let mut log = OsString::from("/LOG=");
            log.push(updates.join(INSTALL_LOG));
            let args = [
                "/VERYSILENT",
                "/SUPPRESSMSGBOXES",
                "/NORESTART",
                "/RELAUNCH=1",
            ];
            let mut args: Vec<OsString> = args.iter().map(OsString::from).collect();
            args.push(log);
            Some((downloaded.to_path_buf(), args))
        }
        Plan::ReplaceFile { target, .. } => {
            Some((target.clone(), vec![OsString::from(AFTER_UPDATE_ARG)]))
        }
        Plan::ReplaceBundle { target, .. } => {
            let args = vec![
                OsString::from("-n"),
                target.as_os_str().to_owned(),
                OsString::from("--args"),
                OsString::from(AFTER_UPDATE_ARG),
            ];
            Some((PathBuf::from(bundle::OPEN), args))
        }
        Plan::OpenPage { .. } => None,
    }
}

/// The worker loop; ends when the [`Worker`] is gone.
fn run(mut core: Core, messages: &Receiver<Message>) {
    core.start();
    loop {
        match core.system.wait(messages, core.wait_secs()) {
            Ok(Message::Request(request)) => core.request(request),
            Ok(Message::Settings(settings)) => core.set_settings(settings),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        core.tick();
    }
}

/// The running service. Dropping it ends the thread after its current step without waiting
/// (a request in flight is not waited for); a running download stops.
pub struct Worker {
    sender: Sender<Message>,
    cancel: Arc<AtomicBool>,
    shared: Arc<Shared>,
}

impl Worker {
    /// Starts the thread. `on_change` is called on it after each change of [`Worker::status`].
    pub fn start(
        config: Config,
        http: Box<dyn Http + Send + Sync>,
        system: Box<dyn System>,
        on_change: OnChange,
    ) -> io::Result<Self> {
        let (sender, messages) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Shared {
            status: Mutex::new(Status {
                state: State::Idle,
                offer: None,
                page_only: None,
                snoozed: false,
                last_check: None,
                error: None,
                notice: None,
            }),
            on_change,
            cancels: Mutex::new(0),
        });
        let (worker_shared, worker_cancel) = (shared.clone(), cancel.clone());
        thread::Builder::new()
            .name("toolcrab-update".into())
            .spawn(move || {
                let core = Core::new(config, http, system, worker_shared, worker_cancel);
                run(core, &messages);
            })?;
        Ok(Self {
            sender,
            cancel,
            shared,
        })
    }

    pub fn status(&self) -> Status {
        lock(&self.shared.status).clone()
    }

    /// Hands `request` to the worker; [`Request::Cancel`] also stops a running download at once. Of
    /// several [`Request::Install`] and [`Request::Cancel`] not handled yet the last one wins.
    pub fn request(&self, request: Request) {
        let mut cancels = lock(&self.shared.cancels);
        match request {
            Request::Cancel => {
                *cancels += 1;
                self.cancel.store(true, Ordering::SeqCst);
            }
            Request::Install => self.cancel.store(false, Ordering::SeqCst),
            _ => {}
        }
        let _ = self.sender.send(Message::Request(request));
    }

    pub fn set_settings(&self, settings: Settings) {
        let _ = self.sender.send(Message::Settings(settings));
    }
}

impl Drop for Worker {
    /// Decision record: `docs/adr/0104-update-install-steps.md`.
    fn drop(&mut self) {
        *lock(&self.shared.cancels) += 1;
        self.cancel.store(true, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests;
