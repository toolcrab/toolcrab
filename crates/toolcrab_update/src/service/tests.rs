use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, Read};
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc::TryRecvError;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use toolcrab_fetch::{Response, TextResponse};

mod stall;

use stall::{Hang, Stall};

use super::*;
use crate::bundle::tests::FakeTools;
use crate::bundle::{APP_NAME, SHARED_HIDDEN_NAME, Tools};
use crate::install::{BundleFacts, Os};

const NOW: u64 = 1_800_000_000;
const HOUR: u64 = 3600;
const LIST_URL: &str = "https://api.test/repos/toolcrab/toolcrab/releases?per_page=10";
const WINDOWS_EXE: &str = r"C:\Users\me\AppData\Local\Programs\Toolcrab\toolcrab.exe";

fn v(text: &str) -> Version {
    Version::parse(text).unwrap()
}

/// A fresh directory under the system temp dir, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("toolcrab-update-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn data(len: usize, seed: u32) -> Vec<u8> {
    let mut x: u32 = 0x9e37_79b9 ^ seed;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[derive(Debug, Clone)]
enum Answer {
    Down,
    Reply {
        status: u16,
        etag: Option<String>,
        reset: Option<u64>,
        body: String,
    },
}

fn ok(body: String) -> Answer {
    Answer::Reply {
        status: 200,
        etag: None,
        reset: None,
        body,
    }
}

fn status(status: u16, reset: Option<u64>) -> Answer {
    Answer::Reply {
        status,
        etag: None,
        reset,
        body: String::new(),
    }
}

/// Longer than any step that is not held.
const SOON: Duration = Duration::from_secs(5);

/// Waits until `done`, at most `SOON`; `what` tells what is wrong when it does not come.
#[track_caller]
fn wait_until(what: impl Fn() -> String, done: impl Fn() -> bool) {
    let deadline = Instant::now() + SOON;
    while !done() {
        assert!(Instant::now() < deadline, "{}", what());
        thread::sleep(Duration::from_millis(2));
    }
}

/// Holds a step of the service, deaf to a cancel, until the test lets it go.
struct Gate {
    /// Told when the step is held; gone once the step has ended.
    reached: Sender<()>,
    /// A message lets the step go on, a closed channel breaks it.
    free: Receiver<()>,
}

impl Gate {
    /// The gate and the test's ends of `reached` and `free`.
    fn new() -> (Self, Receiver<()>, Sender<()>) {
        let (reached, held) = mpsc::channel();
        let (release, free) = mpsc::channel();
        (Self { reached, free }, held, release)
    }

    fn hold(&self) -> Result<(), String> {
        let _ = self.reached.send(());
        self.free.recv().map_err(|_| "timed out".to_string())
    }
}

/// The fake network: scripted answers and every request made.
#[derive(Default)]
struct Net {
    /// Answers to the release list in turn; the last one repeats.
    list: Mutex<VecDeque<Answer>>,
    sums: Mutex<Option<Answer>>,
    files: Mutex<HashMap<String, Vec<u8>>>,
    /// `get_text` calls: url and the ETag sent.
    texts: Mutex<Vec<(String, Option<String>)>>,
    /// `get` calls: url and the offset asked for.
    gets: Mutex<Vec<(String, Option<u64>)>>,
    /// The next body breaks after this many bytes of the file.
    break_at: Mutex<Option<usize>>,
    /// The next body sets the flag after this many bytes of the file.
    cancel_at: Mutex<Option<(usize, Arc<AtomicBool>)>>,
    /// The next request it names hangs.
    stall: Mutex<Option<Stall>>,
}

impl Net {
    fn stall(&self, wanted: impl Fn(Hang) -> bool) -> Option<Stall> {
        lock(&self.stall).take_if(|stall| wanted(stall.at))
    }

    fn list(&self, answers: impl IntoIterator<Item = Answer>) {
        *lock(&self.list) = answers.into_iter().collect();
    }

    fn texts(&self) -> Vec<(String, Option<String>)> {
        lock(&self.texts).clone()
    }

    fn list_requests(&self) -> usize {
        self.texts()
            .iter()
            .filter(|(url, _)| url == LIST_URL)
            .count()
    }

    fn gets(&self) -> Vec<(String, Option<u64>)> {
        lock(&self.gets).clone()
    }
}

struct FakeHttp(Arc<Net>);

impl Http for FakeHttp {
    fn get(&self, url: &str, from: Option<u64>) -> Result<Response, String> {
        lock(&self.0.gets).push((url.to_string(), from));
        if let Some(stall) = self.0.stall(|at| at == Hang::Connect) {
            stall.gate.hold()?;
        }
        let Some(file) = lock(&self.0.files).get(url).cloned() else {
            return Ok(Response {
                status: 404,
                range_start: None,
                total: None,
                body: Box::new(io::empty()),
            });
        };
        let start = from.unwrap_or(0) as usize;
        if from.is_some() && start >= file.len() {
            return Ok(Response {
                status: 416,
                range_start: None,
                total: Some(file.len() as u64),
                body: Box::new(io::empty()),
            });
        }
        Ok(Response {
            status: if from.is_some() { 206 } else { 200 },
            range_start: from,
            total: Some(file.len() as u64),
            body: Box::new(Body {
                file,
                pos: start,
                break_at: lock(&self.0.break_at).take(),
                cancel_at: lock(&self.0.cancel_at).take(),
                stall: self.0.stall(|at| matches!(at, Hang::Body(_))),
            }),
        })
    }

    fn get_text(&self, url: &str, etag: Option<&str>) -> Result<TextResponse, String> {
        lock(&self.0.texts).push((url.to_string(), etag.map(String::from)));
        let answer = if url == LIST_URL {
            if let Some(stall) = self.0.stall(|at| at == Hang::List) {
                stall.gate.hold()?;
            }
            let mut list = lock(&self.0.list);
            if list.len() > 1 {
                list.pop_front()
            } else {
                list.front().cloned()
            }
        } else {
            if let Some(stall) = self.0.stall(|at| at == Hang::Sums) {
                stall.gate.hold()?;
            }
            lock(&self.0.sums).clone()
        };
        match answer.unwrap_or(Answer::Down) {
            Answer::Down => Err("connection refused".into()),
            Answer::Reply {
                status,
                etag,
                reset,
                body,
            } => Ok(TextResponse {
                status,
                etag,
                rate_reset: reset,
                body,
            }),
        }
    }
}

/// Hands out at most 8 KiB per read, from `pos` of the whole `file`.
struct Body {
    file: Vec<u8>,
    pos: usize,
    break_at: Option<usize>,
    cancel_at: Option<(usize, Arc<AtomicBool>)>,
    stall: Option<Stall>,
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.break_at.is_some_and(|at| self.pos >= at) {
            return Err(io::ErrorKind::ConnectionReset.into());
        }
        let mut end = self
            .file
            .len()
            .min(self.pos + 8192)
            .min(self.pos + buf.len());
        if let Some(at) = self.break_at {
            end = end.min(at);
        }
        if let Some(stall) = &self.stall
            && let Hang::Body(at) = stall.at
        {
            if self.pos < at {
                end = end.min(at);
            } else {
                stall.gate.hold().map_err(io::Error::other)?;
                self.stall = None;
            }
        }
        let n = end - self.pos;
        buf[..n].copy_from_slice(&self.file[self.pos..end]);
        self.pos = end;
        if let Some((at, flag)) = &self.cancel_at
            && self.pos >= *at
        {
            flag.store(true, Ordering::SeqCst);
        }
        Ok(n)
    }
}

/// A started program, its arguments and `pending` as saved when it started.
type Spawned = (PathBuf, Vec<OsString>, Option<String>);

/// The fake world: clock, saved state, file facts, started programs.
struct World {
    now: Mutex<u64>,
    saved: Mutex<Option<Saved>>,
    saves: AtomicUsize,
    loads: AtomicUsize,
    updates: PathBuf,
    not_writable: Mutex<HashSet<PathBuf>>,
    /// Renames to these paths fail; every other one is done for real.
    rename_fails_to: Mutex<HashSet<PathBuf>>,
    spawn_fails: AtomicBool,
    /// Programs started, with `pending` as saved at that moment.
    spawned: Mutex<Vec<Spawned>>,
    /// Every published state (`Rig::history`), and its length when each start was tried.
    history: Arc<Mutex<Vec<State>>>,
    published_at_spawn: Mutex<Vec<usize>>,
    /// Timeouts `wait` still gives before it reports the end.
    timeouts: AtomicUsize,
    tools: FakeTools,
}

impl World {
    fn now(&self) -> u64 {
        *lock(&self.now)
    }

    fn set_now(&self, now: u64) {
        *lock(&self.now) = now;
    }

    fn saved(&self) -> Saved {
        lock(&self.saved).clone().unwrap_or_default()
    }

    fn spawned(&self) -> Vec<Spawned> {
        lock(&self.spawned).clone()
    }
}

struct FakeSystem(Arc<World>);

impl System for FakeSystem {
    fn now(&self) -> u64 {
        self.0.now()
    }

    fn load(&self) -> Saved {
        self.0.loads.fetch_add(1, Ordering::SeqCst);
        self.0.saved()
    }

    fn save(&self, saved: &Saved) {
        self.0.saves.fetch_add(1, Ordering::SeqCst);
        *lock(&self.0.saved) = Some(saved.clone());
    }

    fn updates_dir(&self) -> PathBuf {
        self.0.updates.clone()
    }

    fn identity(&self, path: &Path) -> Option<FileId> {
        system::file_id(path)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        if lock(&self.0.rename_fails_to).contains(to) {
            return Err(io::Error::other("refused"));
        }
        fs::rename(from, to)
    }

    fn writable(&self, dir: &Path) -> bool {
        !lock(&self.0.not_writable).contains(dir)
    }

    fn tools(&self) -> &dyn Tools {
        &self.0.tools
    }

    fn spawn_detached(&self, program: &Path, args: &[OsString]) -> Result<(), String> {
        let published = lock(&self.0.history).len();
        lock(&self.0.published_at_spawn).push(published);
        if self.0.spawn_fails.load(Ordering::SeqCst) {
            return Err("no such file".into());
        }
        let pending = self.0.saved().pending;
        lock(&self.0.spawned).push((program.to_path_buf(), args.to_vec(), pending));
        Ok(())
    }

    fn wait(
        &self,
        messages: &Receiver<Message>,
        secs: Option<u64>,
    ) -> Result<Message, RecvTimeoutError> {
        match messages.try_recv() {
            Ok(message) => Ok(message),
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => {
                let left = self.0.timeouts.load(Ordering::SeqCst);
                if left == 0 {
                    return Err(RecvTimeoutError::Disconnected);
                }
                self.0.timeouts.store(left - 1, Ordering::SeqCst);
                self.0.set_now(self.0.now() + secs.unwrap_or(HOUR));
                Err(RecvTimeoutError::Timeout)
            }
        }
    }
}

fn facts(os: Os, exe: &str) -> ProgramFacts {
    ProgramFacts {
        os,
        debug_build: false,
        cargo_run: false,
        exe: PathBuf::from(exe),
        appimage: None,
        uninstaller_beside_exe: false,
        bundle: None,
    }
}

fn windows() -> ProgramFacts {
    ProgramFacts {
        uninstaller_beside_exe: true,
        ..facts(Os::Windows, WINDOWS_EXE)
    }
}

const SETTINGS: Settings = Settings {
    check: true,
    every_hours: 24,
    automatic: false,
};

struct Rig {
    dir: TempDir,
    net: Arc<Net>,
    world: Arc<World>,
    shared: Arc<Shared>,
    cancel: Arc<AtomicBool>,
    /// The next download progress of at least this many bytes sets `cancel`, once.
    cancel_at_progress: Arc<Mutex<Option<u64>>>,
    changes: Arc<AtomicUsize>,
    /// Every published state, in order.
    history: Arc<Mutex<Vec<State>>>,
    facts: ProgramFacts,
    running: Version,
    settings: Settings,
    arch: Arch,
    after_update: bool,
}

impl Rig {
    fn new(facts: ProgramFacts) -> Self {
        let dir = TempDir::new();
        let history = Arc::new(Mutex::new(Vec::new()));
        let world = Arc::new(World {
            now: Mutex::new(NOW),
            saved: Mutex::new(None),
            saves: AtomicUsize::new(0),
            loads: AtomicUsize::new(0),
            updates: dir.0.join("cache").join("updates"),
            not_writable: Mutex::new(HashSet::new()),
            rename_fails_to: Mutex::new(HashSet::new()),
            spawn_fails: AtomicBool::new(false),
            spawned: Mutex::new(Vec::new()),
            history: history.clone(),
            published_at_spawn: Mutex::new(Vec::new()),
            timeouts: AtomicUsize::new(0),
            tools: FakeTools::release("1.1.0"),
        });
        let changes = Arc::new(AtomicUsize::new(0));
        let (counter, seen) = (changes.clone(), history.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_at_progress = Arc::new(Mutex::new(None));
        let (flag, wanted) = (cancel.clone(), cancel_at_progress.clone());
        let published: Arc<std::sync::OnceLock<std::sync::Weak<Shared>>> = Arc::default();
        let reader = published.clone();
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
            on_change: Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                if let Some(shared) = reader.get().and_then(std::sync::Weak::upgrade) {
                    let state = lock(&shared.status).state.clone();
                    if let State::Downloading { done, .. } = state
                        && lock(&wanted).take_if(|at| done >= *at).is_some()
                    {
                        flag.store(true, Ordering::SeqCst);
                    }
                    lock(&seen).push(state);
                }
            }),
            cancels: Mutex::new(0),
        });
        let _ = published.set(Arc::downgrade(&shared));
        Self {
            dir,
            net: Arc::new(Net::default()),
            world,
            shared,
            cancel,
            cancel_at_progress,
            changes,
            history,
            facts,
            running: v("1.0.0"),
            settings: SETTINGS,
            arch: Arch::X64,
            after_update: false,
        }
    }

    /// A signed app at `<dir>/Applications/Toolcrab.app` that may update in place, whose
    /// tools answer as `tools`.
    fn mac_app(tools: FakeTools) -> Self {
        let mut rig = Rig::new(facts(Os::MacOs, ""));
        let app = rig.mac_app_path();
        rig.facts.exe = app.join("Contents").join("MacOS").join("toolcrab");
        rig.facts.bundle = Some(BundleFacts {
            translocated: false,
            read_only_volume: false,
            folder_writable: true,
            signed_by_us: true,
        });
        rig.arch = Arch::Arm64;
        write_app(&app, "old");
        Arc::get_mut(&mut rig.world).unwrap().tools = tools;
        rig
    }

    fn mac_app_path(&self) -> PathBuf {
        self.dir.0.join("Applications").join(APP_NAME)
    }

    /// An AppImage at `<dir>/apps/Toolcrab.AppImage` holding `old`.
    fn appimage(old: &[u8]) -> Self {
        let mut rig = Rig::new(facts(Os::Linux, "/tmp/.mount_Tool/usr/bin/toolcrab"));
        let path = rig.appimage_path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, old).unwrap();
        rig.facts.appimage = Some(path.clone());
        rig
    }

    fn appimage_path(&self) -> PathBuf {
        self.dir.0.join("apps").join("Toolcrab.AppImage")
    }

    /// A worker core as the program starts; `start` has run.
    fn core(&self) -> Core {
        self.core_with(Box::new(FakeSystem(self.world.clone())))
    }

    fn core_with(&self, system: Box<dyn System>) -> Core {
        let config = Config {
            facts: self.facts.clone(),
            running: self.running.clone(),
            arch: self.arch,
            source: Source {
                api_base: "https://api.test/".into(),
                repo: "toolcrab/toolcrab",
            },
            settings: self.settings,
            after_update: self.after_update,
        };
        let mut core = Core::new(
            config,
            Box::new(FakeHttp(self.net.clone())),
            system,
            self.shared.clone(),
            self.cancel.clone(),
        );
        core.start();
        core
    }

    /// Runs `core` on a thread of its own, with `first` asked before its loop starts.
    fn run(&self, core: Core, first: Request) -> (Worker, JoinHandle<()>) {
        let (sender, messages) = mpsc::channel();
        let worker = Worker {
            sender,
            cancel: self.cancel.clone(),
            shared: self.shared.clone(),
        };
        worker.request(first);
        (worker, thread::spawn(move || run(core, &messages)))
    }

    fn status(&self) -> Status {
        lock(&self.shared.status).clone()
    }

    fn state(&self) -> State {
        self.status().state
    }

    fn at(&self, now: u64, core: &mut Core) {
        self.world.set_now(now);
        core.tick();
    }

    /// Serves `tag` with `file` as this install's asset (announced as `size`, else its
    /// length) and a `SHA256SUMS` listing `file`'s hash.
    fn serve(&self, tag: &str, file: &[u8], size: Option<u64>) {
        let version = v(tag);
        let install = install::kind(&self.facts);
        let name = install::asset_name(&install, &version, self.arch).unwrap();
        let size = size.unwrap_or(file.len() as u64);
        self.net.list([ok(list(&[release(
            tag,
            &[(&name, size), (SUMS_NAME, 100)],
        )]))]);
        *lock(&self.net.sums) = Some(ok(format!("{}  {name}\n", hex(file))));
        lock(&self.net.files).insert(url(tag, &name), file.to_vec());
    }

    fn asset_url(&self, tag: &str) -> String {
        let install = install::kind(&self.facts);
        url(
            tag,
            &install::asset_name(&install, &v(tag), self.arch).unwrap(),
        )
    }
}

fn url(tag: &str, name: &str) -> String {
    format!("https://files.test/{tag}/{name}")
}

fn release(tag: &str, assets: &[(&str, u64)]) -> String {
    let assets: Vec<String> = assets
        .iter()
        .map(|(name, size)| {
            format!(
                r#"{{"name":"{name}","size":{size},"browser_download_url":"{}"}}"#,
                url(tag, name)
            )
        })
        .collect();
    format!(
        r#"{{"tag_name":"{tag}","draft":false,"prerelease":false,
            "html_url":"https://github.com/toolcrab/toolcrab/releases/tag/{tag}",
            "body":"- Faster start","published_at":null,"assets":[{}]}}"#,
        assets.join(",")
    )
}

fn list(releases: &[String]) -> String {
    format!("[{}]", releases.join(","))
}

fn available(version: &str) -> State {
    State::Available {
        version: v(version),
    }
}

fn notice(rig: &Rig) -> Option<Notice> {
    rig.status().notice.map(|(_, notice)| notice)
}

#[test]
fn the_list_url_has_no_double_slash() {
    let source = Source::default();
    assert_eq!(
        source.list_url(),
        "https://api.github.com/repos/toolcrab/toolcrab/releases?per_page=10"
    );
    let trailing = Source {
        api_base: "http://127.0.0.1:8080/".into(),
        repo: "me/fork",
    };
    assert_eq!(
        trailing.list_url(),
        "http://127.0.0.1:8080/repos/me/fork/releases?per_page=10"
    );
}

#[test]
fn the_first_timed_check_waits_30_seconds_after_the_start() {
    let rig = Rig::new(windows());
    rig.serve("v1.1.0", b"new", None);
    let mut core = rig.core();
    assert_eq!(core.wait_secs(), Some(30));
    rig.at(NOW + 29, &mut core);
    assert_eq!(rig.net.list_requests(), 0);
    assert_eq!(core.wait_secs(), Some(1));
    rig.at(NOW + 30, &mut core);
    assert_eq!(rig.net.list_requests(), 1);
    assert_eq!(rig.state(), available("1.1.0"));
    assert_eq!(notice(&rig), Some(Notice::Available(v("1.1.0"))));
    assert_eq!(
        core.wait_secs(),
        Some(60),
        "then the wall clock every minute"
    );
    let offer = rig.status().offer.unwrap();
    assert_eq!(offer.version, v("1.1.0"));
    assert_eq!(
        offer.page_url,
        "https://github.com/toolcrab/toolcrab/releases/tag/v1.1.0"
    );
    assert_eq!(offer.notes, vec![Line::Bullet("Faster start".into())]);
    assert_eq!(rig.status().last_check, Some(NOW + 30));
}

#[test]
fn the_next_timed_check_comes_after_the_interval_from_the_saved_last_check() {
    let rig = Rig::new(windows());
    rig.serve("v1.1.0", b"new", None);
    *lock(&rig.world.saved) = Some(Saved {
        last_check: Some(NOW - 23 * HOUR),
        ..Saved::default()
    });
    let mut core = rig.core();
    rig.at(NOW + 30, &mut core);
    assert_eq!(rig.net.list_requests(), 0, "only 23 h since the last check");
    rig.at(NOW + HOUR - 1, &mut core);
    assert_eq!(rig.net.list_requests(), 0);
    rig.at(NOW + HOUR, &mut core);
    assert_eq!(rig.net.list_requests(), 1);
}

#[test]
fn timed_checks_off_make_no_request_but_check_now_does() {
    let mut rig = Rig::new(windows());
    rig.settings.check = false;
    rig.serve("v1.1.0", b"new", None);
    let mut core = rig.core();
    assert_eq!(core.wait_secs(), None);
    rig.at(NOW + 400 * HOUR, &mut core);
    assert_eq!(rig.net.list_requests(), 0);
    core.request(Request::CheckNow);
    assert_eq!(rig.net.list_requests(), 1);
    assert_eq!(rig.state(), available("1.1.0"));
    core.set_settings(SETTINGS);
    rig.at(NOW + 400 * HOUR + 24 * HOUR, &mut core);
    assert_eq!(rig.net.list_requests(), 2, "turned on while running");
}

#[test]
fn a_timed_check_without_network_is_silent_and_retried_after_an_hour() {
    let rig = Rig::new(windows());
    rig.net.list([Answer::Down]);
    let mut core = rig.core();
    rig.at(NOW + 30, &mut core);
    assert_eq!(rig.state(), State::CheckFailed);
    assert_eq!(rig.status().error, Some(Failure::Offline));
    assert_eq!(notice(&rig), None, "a timed check fails silently");
    rig.at(NOW + 30 + HOUR - 1, &mut core);
    assert_eq!(rig.net.list_requests(), 1);
    rig.serve("v1.1.0", b"new", None);
    rig.at(NOW + 30 + HOUR, &mut core);
    assert_eq!(rig.net.list_requests(), 2);
    assert_eq!(rig.state(), available("1.1.0"));
    assert_eq!(rig.status().error, None);
    rig.at(NOW + 30 + 2 * HOUR, &mut core);
    assert_eq!(
        rig.net.list_requests(),
        2,
        "a success waits the full interval"
    );
}

#[test]
fn a_check_the_user_asked_for_reports_no_network() {
    let rig = Rig::new(windows());
    rig.net.list([Answer::Down]);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    assert_eq!(rig.state(), State::CheckFailed);
    assert_eq!(notice(&rig), Some(Notice::CheckFailed));
    assert_eq!(rig.status().error, Some(Failure::Offline));
    assert_eq!(rig.world.saved().last_check, Some(NOW));
}

#[test]
fn a_rate_limit_with_a_future_reset_waits_until_then() {
    let rig = Rig::new(windows());
    rig.net.list([status(403, Some(NOW + 30 + 5 * HOUR))]);
    let mut core = rig.core();
    rig.at(NOW + 30, &mut core);
    let until = NOW + 30 + 5 * HOUR;
    assert_eq!(rig.status().error, Some(Failure::RateLimited { until }));
    rig.at(NOW + 30 + HOUR, &mut core);
    rig.at(until - 1, &mut core);
    assert_eq!(rig.net.list_requests(), 1, "not after the usual hour");
    rig.at(until, &mut core);
    assert_eq!(rig.net.list_requests(), 2);
}

#[test]
fn a_rate_limit_far_away_is_waited_at_most_a_day() {
    let rig = Rig::new(windows());
    rig.net.list([status(429, Some(NOW + 1000 * HOUR))]);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    let until = NOW + MAX_WAIT;
    assert_eq!(rig.status().error, Some(Failure::RateLimited { until }));
    rig.at(until - 1, &mut core);
    assert_eq!(rig.net.list_requests(), 1);
    rig.at(until, &mut core);
    assert_eq!(rig.net.list_requests(), 2);
}

#[test]
fn a_403_with_a_past_or_no_reset_is_a_server_error_retried_after_an_hour() {
    for reset in [Some(NOW - 1), Some(NOW + 30), None] {
        let rig = Rig::new(windows());
        rig.net.list([status(403, reset)]);
        let mut core = rig.core();
        rig.at(NOW + 30, &mut core);
        assert_eq!(rig.status().error, Some(Failure::Server(403)), "{reset:?}");
        rig.at(NOW + 30 + HOUR - 1, &mut core);
        assert_eq!(rig.net.list_requests(), 1, "{reset:?}");
        rig.at(NOW + 30 + HOUR, &mut core);
        assert_eq!(rig.net.list_requests(), 2, "{reset:?}");
    }
}

#[test]
fn a_304_keeps_the_cached_release_and_the_etag_across_starts() {
    let rig = Rig::new(windows());
    let body = list(&[release(
        "v1.1.0",
        &[
            ("Toolcrab-1.1.0-windows-x64-setup.exe", 3),
            ("SHA256SUMS", 9),
        ],
    )]);
    rig.net.list([
        Answer::Reply {
            status: 200,
            etag: Some("\"abc\"".into()),
            reset: None,
            body,
        },
        status(304, None),
    ]);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    assert_eq!(rig.state(), available("1.1.0"));
    drop(core);

    let mut core = rig.core();
    assert_eq!(rig.state(), State::Idle);
    core.request(Request::CheckNow);
    assert_eq!(rig.state(), available("1.1.0"));
    assert_eq!(rig.status().offer.unwrap().version, v("1.1.0"));
    let texts = rig.net.texts();
    assert_eq!(texts[0].1, None);
    assert_eq!(texts[1].1.as_deref(), Some("\"abc\""));
    let saved = rig.world.saved();
    assert_eq!(saved.etag.as_deref(), Some("\"abc\""));
    let cached = saved.release.unwrap();
    let names: Vec<&str> = cached.assets.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(
        names,
        ["Toolcrab-1.1.0-windows-x64-setup.exe", "SHA256SUMS"]
    );
}

#[test]
fn the_etag_of_another_running_version_is_not_sent() {
    let mut rig = Rig::new(windows());
    *lock(&rig.world.saved) = Some(Saved {
        etag: Some("\"old\"".into()),
        checked_on: Some("0.9.0".into()),
        ..Saved::default()
    });
    rig.running = v("1.0.0");
    rig.net.list([ok("[]".into())]);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    assert_eq!(rig.net.texts()[0].1, None);
    assert_eq!(rig.world.saved().checked_on.as_deref(), Some("1.0.0"));
}

#[test]
fn an_answer_that_is_not_a_release_list_fails_and_keeps_the_old_etag() {
    for body in [
        "{not json",
        r#"{"message":"Not Found"}"#,
        r#"[{"tag_name":1}]"#,
    ] {
        let rig = Rig::new(windows());
        rig.net.list([Answer::Reply {
            status: 200,
            etag: Some("\"new\"".into()),
            reset: None,
            body: body.into(),
        }]);
        let mut core = rig.core();
        core.request(Request::CheckNow);
        assert_eq!(rig.state(), State::CheckFailed, "{body}");
        assert_eq!(rig.status().error, Some(Failure::BadList), "{body}");
        assert_eq!(rig.world.saved().etag, None, "{body}");
    }
}

#[test]
fn a_server_error_is_named_by_its_status() {
    let rig = Rig::new(windows());
    rig.net.list([status(502, None)]);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    assert_eq!(rig.status().error, Some(Failure::Server(502)));
}

#[test]
fn nothing_newer_is_up_to_date() {
    let cases: [&[&str]; 4] = [
        &[],
        &["v1.0.0"],
        &["v0.9.0", "v1.0.0-rc.1"],
        &["v1.1.0-beta.1", "v2.0.0-rc.1"],
    ];
    for tags in cases {
        let rig = Rig::new(windows());
        let releases: Vec<String> = tags.iter().map(|tag| release(tag, &[])).collect();
        rig.net.list([ok(list(&releases))]);
        let mut core = rig.core();
        core.request(Request::CheckNow);
        assert_eq!(rig.state(), State::UpToDate, "{tags:?}");
        assert_eq!(rig.status().offer, None, "{tags:?}");
        assert_eq!(rig.world.saved().release, None, "{tags:?}");
    }
}

#[test]
fn a_final_user_gets_the_newest_final_past_a_pre_release() {
    let rig = Rig::new(windows());
    rig.net.list([ok(list(&[
        release("v1.2.0-beta.1", &[]),
        release("v1.0.1", &[]),
    ]))]);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    assert_eq!(rig.state(), available("1.0.1"));
}

#[test]
fn a_release_without_this_arch_only_opens_the_page_even_when_automatic() {
    let mut rig = Rig::new(windows());
    rig.settings.automatic = true;
    rig.net.list([ok(list(&[release(
        "v1.1.0",
        &[
            ("Toolcrab-1.1.0-windows-arm64-setup.exe", 5),
            ("SHA256SUMS", 9),
        ],
    )]))]);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    assert_eq!(rig.state(), available("1.1.0"));
    assert_eq!(rig.status().page_only, Some(PageReason::NoAsset));
    core.request(Request::Install);
    assert_eq!(rig.state(), available("1.1.0"));
    assert!(rig.net.gets().is_empty());
    assert_eq!(rig.net.texts().len(), 1, "no SHA256SUMS either");
}

#[test]
fn a_package_install_is_offered_with_the_page_only() {
    let rig = Rig::new(facts(Os::Linux, "/usr/bin/toolcrab"));
    rig.serve("v1.1.0", b"deb", None);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    assert_eq!(rig.state(), available("1.1.0"));
    assert_eq!(rig.status().page_only, Some(PageReason::Manual));
    core.request(Request::Install);
    assert!(rig.net.gets().is_empty());
}

#[test]
fn install_downloads_checks_and_restart_starts_the_silent_installer() {
    let rig = Rig::new(windows());
    let file = data(300_000, 1);
    rig.serve("v1.1.0", &file, None);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    let before = rig.changes.load(Ordering::SeqCst);
    core.request(Request::Install);
    assert!(rig.changes.load(Ordering::SeqCst) > before);
    assert_eq!(
        rig.state(),
        State::Ready {
            version: v("1.1.0")
        }
    );
    assert_eq!(notice(&rig), Some(Notice::Ready(v("1.1.0"))));
    let name = "Toolcrab-1.1.0-windows-x64-setup.exe";
    let installer = rig.world.updates.join(name);
    assert_eq!(fs::read(&installer).unwrap(), file);
    assert_eq!(rig.net.gets(), vec![(rig.asset_url("v1.1.0"), None)]);
    assert!(rig.world.spawned().is_empty(), "the restart is asked");

    core.request(Request::Restart);
    assert_eq!(
        rig.state(),
        State::Installing {
            version: v("1.1.0")
        }
    );
    let spawned = rig.world.spawned();
    assert_eq!(spawned.len(), 1);
    let (program, args, pending) = &spawned[0];
    assert_eq!(program, &installer);
    let mut log = OsString::from("/LOG=");
    log.push(rig.world.updates.join(INSTALL_LOG));
    let expected: Vec<OsString> = [
        "/VERYSILENT",
        "/SUPPRESSMSGBOXES",
        "/NORESTART",
        "/RELAUNCH=1",
    ]
    .iter()
    .map(OsString::from)
    .chain([log])
    .collect();
    assert_eq!(args, &expected);
    assert_eq!(
        pending.as_deref(),
        Some("1.1.0"),
        "pending saved before the start"
    );
}

#[test]
fn an_installer_that_cannot_start_fails_and_clears_pending() {
    let rig = Rig::new(windows());
    rig.serve("v1.1.0", b"installer", None);
    rig.world.spawn_fails.store(true, Ordering::SeqCst);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    core.request(Request::Install);
    core.request(Request::Restart);
    assert_eq!(
        rig.state(),
        State::InstallFailed {
            version: v("1.1.0")
        }
    );
    assert_eq!(rig.status().error, Some(Failure::StartFailed));
    assert_eq!(rig.world.saved().pending, None);
}

#[test]
fn installing_is_published_once_and_only_after_the_start_returned() {
    for appimage in [false, true] {
        for fails in [false, true] {
            let rig = if appimage {
                Rig::appimage(b"old appimage")
            } else {
                Rig::new(windows())
            };
            rig.serve("v1.1.0", b"new version", None);
            rig.world.spawn_fails.store(fails, Ordering::SeqCst);
            let mut core = rig.core();
            core.request(Request::CheckNow);
            core.request(Request::Install);
            core.request(Request::Restart);
            let case = format!("appimage: {appimage}, start fails: {fails}");
            let at_spawn = lock(&rig.world.published_at_spawn).clone();
            assert_eq!(at_spawn.len(), 1, "{case}");
            let history = lock(&rig.history).clone();
            let installing = |state: &State| matches!(state, State::Installing { .. });
            assert!(
                !history[..at_spawn[0]].iter().any(installing),
                "nothing lets the app quit before the start returned: {case}"
            );
            let after = history[at_spawn[0]..]
                .iter()
                .filter(|s| installing(s))
                .count();
            assert_eq!(after, usize::from(!fails), "{case}");
            let expected = if fails {
                State::InstallFailed {
                    version: v("1.1.0"),
                }
            } else {
                State::Installing {
                    version: v("1.1.0"),
                }
            };
            assert_eq!(rig.state(), expected, "{case}");
            assert_eq!(rig.world.saved().pending.is_some(), !fails, "{case}");
        }
    }
}

#[test]
fn automatic_downloads_without_asking_but_waits_for_the_restart() {
    let mut rig = Rig::new(windows());
    rig.settings.automatic = true;
    rig.serve("v1.1.0", b"installer", None);
    let mut core = rig.core();
    rig.at(NOW + 30, &mut core);
    assert_eq!(
        rig.state(),
        State::Ready {
            version: v("1.1.0")
        }
    );
    assert_eq!(rig.net.gets().len(), 1);
    assert!(rig.world.spawned().is_empty());
}

#[test]
fn sums_without_the_file_or_unreadable_fail_before_any_download() {
    let cases = [
        (
            "0".repeat(64) + "  Toolcrab-1.1.0-linux-x86_64.AppImage\n",
            Failure::NotInSums,
        ),
        ("not a checksum list\n".to_string(), Failure::BadSums),
        (format!("{}  a\n", "z".repeat(64)), Failure::BadSums),
    ];
    for (sums, failure) in cases {
        let rig = Rig::new(windows());
        rig.serve("v1.1.0", b"installer", None);
        *lock(&rig.net.sums) = Some(ok(sums.clone()));
        let mut core = rig.core();
        core.request(Request::CheckNow);
        core.request(Request::Install);
        assert_eq!(
            rig.state(),
            State::DownloadFailed {
                version: v("1.1.0")
            },
            "{sums}"
        );
        assert_eq!(rig.status().error, Some(failure), "{sums}");
        assert!(rig.net.gets().is_empty(), "{sums}");
    }
}

#[test]
fn sums_that_cannot_be_fetched_fail_the_download() {
    for (answer, failure) in [
        (Answer::Down, Failure::Offline),
        (status(404, None), Failure::Server(404)),
    ] {
        let rig = Rig::new(windows());
        rig.serve("v1.1.0", b"installer", None);
        *lock(&rig.net.sums) = Some(answer);
        let mut core = rig.core();
        core.request(Request::CheckNow);
        core.request(Request::Install);
        assert_eq!(rig.status().error, Some(failure));
        assert!(rig.net.gets().is_empty());
    }
}

#[test]
fn a_wrong_hash_removes_the_part_and_fails() {
    let rig = Rig::new(windows());
    rig.serve("v1.1.0", b"installer", None);
    *lock(&rig.net.sums) = Some(ok(format!(
        "{}  Toolcrab-1.1.0-windows-x64-setup.exe\n",
        hex(b"another file")
    )));
    let mut core = rig.core();
    core.request(Request::CheckNow);
    core.request(Request::Install);
    assert_eq!(rig.status().error, Some(Failure::Damaged));
    assert_eq!(notice(&rig), Some(Notice::DownloadFailed(v("1.1.0"))));
    let left: Vec<_> = fs::read_dir(&rig.world.updates).unwrap().collect();
    assert!(left.is_empty(), "neither the file nor its .part stays");
}

#[test]
fn an_announced_size_other_than_the_file_is_damaged() {
    for size in [8, 10] {
        let rig = Rig::new(windows());
        rig.serve("v1.1.0", b"installer", Some(size));
        let mut core = rig.core();
        core.request(Request::CheckNow);
        core.request(Request::Install);
        assert_eq!(rig.status().error, Some(Failure::Damaged), "{size}");
        assert!(
            !rig.world
                .updates
                .join("Toolcrab-1.1.0-windows-x64-setup.exe")
                .exists()
        );
    }
}

#[test]
fn a_broken_download_resumes_from_its_part() {
    let rig = Rig::new(windows());
    let file = data(100_000, 2);
    rig.serve("v1.1.0", &file, None);
    *lock(&rig.net.break_at) = Some(40_000);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    core.request(Request::Install);
    assert_eq!(rig.status().error, Some(Failure::Offline));
    let part = rig
        .world
        .updates
        .join("Toolcrab-1.1.0-windows-x64-setup.exe.part");
    assert_eq!(fs::metadata(&part).unwrap().len(), 40_000);
    core.request(Request::Install);
    assert_eq!(
        rig.state(),
        State::Ready {
            version: v("1.1.0")
        }
    );
    assert_eq!(rig.status().error, None);
    let url = rig.asset_url("v1.1.0");
    assert_eq!(
        rig.net.gets(),
        vec![(url.clone(), None), (url, Some(40_000))]
    );
}

#[test]
fn cancel_mid_download_offers_again_and_the_next_install_starts_clean() {
    let rig = Rig::new(windows());
    let file = data(100_000, 3);
    rig.serve("v1.1.0", &file, None);
    *lock(&rig.net.cancel_at) = Some((30_000, rig.cancel.clone()));
    let mut core = rig.core();
    core.request(Request::CheckNow);
    core.request(Request::Install);
    assert_eq!(rig.state(), available("1.1.0"));
    let part = rig
        .world
        .updates
        .join("Toolcrab-1.1.0-windows-x64-setup.exe.part");
    assert!(!part.exists(), "the part is dropped");
    core.request(Request::Cancel);
    assert!(!rig.cancel.load(Ordering::SeqCst), "the flag is reset");
    core.request(Request::Install);
    assert_eq!(
        rig.state(),
        State::Ready {
            version: v("1.1.0")
        }
    );
    let url = rig.asset_url("v1.1.0");
    assert_eq!(rig.net.gets(), vec![(url.clone(), None), (url, None)]);
}

/// A rig of each kind that downloads one file, and the folder and name of its finished file.
fn file_rigs() -> [(Rig, PathBuf, String); 2] {
    let windows = Rig::new(windows());
    let updates = windows.world.updates.clone();
    let appimage = Rig::appimage(b"old appimage");
    let apps = appimage.appimage_path().parent().unwrap().to_path_buf();
    [
        (
            windows,
            updates,
            "Toolcrab-1.1.0-windows-x64-setup.exe".into(),
        ),
        (appimage, apps, prepared("v1.1.0")),
    ]
}

/// The download was cancelled: v1.1.0 is offered as before, was never ready, and nothing of it
/// is left in `dir`. The next install starts from the first byte.
#[track_caller]
fn assert_cancelled_then_installs(rig: &Rig, core: &mut Core, dir: &Path, name: &str) {
    assert_eq!(rig.state(), available("1.1.0"), "{name}");
    assert_eq!(rig.status().error, None, "{name}");
    assert!(!lock(&rig.history).contains(&ready("1.1.0")), "{name}");
    assert_eq!(
        notice(rig),
        Some(Notice::Available(v("1.1.0"))),
        "{name}: no other notice"
    );
    let left = entries(dir);
    assert!(
        left.is_empty() || left == ["Toolcrab.AppImage"],
        "{left:?} is left"
    );

    core.request(Request::Cancel);
    let before = rig.net.gets().len();
    core.request(Request::Install);
    assert_eq!(rig.state(), ready("1.1.0"), "{name}");
    assert_eq!(notice(rig), Some(Notice::Ready(v("1.1.0"))), "{name}");
    assert_eq!(
        rig.net.gets()[before..],
        [(rig.asset_url("v1.1.0"), None)],
        "{name}: a fresh download"
    );
    assert!(dir.join(name).exists(), "{name}");
}

#[test]
fn a_cancel_at_the_last_progress_of_a_fresh_download_is_a_cancel() {
    for (rig, dir, name) in file_rigs() {
        let file = data(100_000, 6);
        rig.serve("v1.1.0", &file, None);
        let mut core = rig.core();
        core.request(Request::CheckNow);
        *lock(&rig.cancel_at_progress) = Some(file.len() as u64);
        core.request(Request::Install);
        assert!(rig.cancel.load(Ordering::SeqCst), "{name}");
        assert_cancelled_then_installs(&rig, &mut core, &dir, &name);
    }
}

/// Decision record: `docs/adr/0104-update-install-steps.md`.
#[test]
fn a_cancel_while_a_finished_file_is_checked_removes_it() {
    let step = toolcrab_fetch::PROGRESS_STEP;
    let file = data(2 * step as usize + 10, 7);
    let len = file.len() as u64;
    for cancel_at in [step, len] {
        for (rig, dir, name) in file_rigs() {
            rig.serve("v1.1.0", &file, None);
            let mut core = rig.core();
            core.request(Request::CheckNow);
            fs::create_dir_all(&dir).unwrap();
            let finished = match core.install {
                Install::AppImage(_) => part_name(&name),
                _ => name.clone(),
            };
            fs::write(dir.join(finished), &file).unwrap();
            *lock(&rig.cancel_at_progress) = Some(cancel_at);
            core.request(Request::Install);
            assert!(rig.cancel.load(Ordering::SeqCst), "{name} {cancel_at}");
            assert!(rig.net.gets().is_empty(), "{name}: only checked");
            assert_cancelled_then_installs(&rig, &mut core, &dir, &name);
        }
    }
}

#[test]
fn a_finished_file_that_is_checked_without_a_cancel_is_ready() {
    for (rig, dir, name) in file_rigs() {
        let file = data(100_000, 8);
        rig.serve("v1.1.0", &file, None);
        let mut core = rig.core();
        core.request(Request::CheckNow);
        fs::create_dir_all(&dir).unwrap();
        let (finished, gets) = match core.install {
            Install::AppImage(_) => (
                part_name(&name),
                vec![(rig.asset_url("v1.1.0"), Some(file.len() as u64))],
            ),
            _ => (name.clone(), vec![]),
        };
        fs::write(dir.join(finished), &file).unwrap();
        core.request(Request::Install);
        assert_eq!(rig.state(), ready("1.1.0"), "{name}");
        assert_eq!(rig.net.gets(), gets, "{name}: nothing is downloaded again");
        assert_eq!(fs::read(dir.join(&name)).unwrap(), file, "{name}");
    }
}

/// Runs the steps of `Core::download` on `rig`, with a cancel between the last byte (for a Mac:
/// the check of the unpacked app) and the last look for a cancel when `cancelled`.
fn downloaded_then(rig: &Rig, cancelled: bool) -> Core {
    let mut core = rig.core();
    core.request(Request::CheckNow);
    let version = v("1.1.0");
    core.machine = State::Downloading {
        version: version.clone(),
        done: 0,
        total: 0,
    };
    let http = Stoppable::new(core.http.clone(), rig.cancel.clone());
    let prepared = core.prepare(&version, &http);
    let path = prepared.as_ref().unwrap().as_ref().unwrap().path.clone();
    assert!(path.exists(), "the file is finished: {path:?}");
    rig.cancel.store(cancelled, Ordering::SeqCst);
    let event = core.settle(prepared, &http);
    core.feed(event);
    core
}

#[test]
fn a_cancel_after_the_last_byte_is_a_cancel() {
    for (rig, dir, name) in file_rigs() {
        rig.serve("v1.1.0", &data(100_000, 9), None);
        let mut core = downloaded_then(&rig, true);
        assert_cancelled_then_installs(&rig, &mut core, &dir, &name);
    }

    let rig = Rig::mac_app(FakeTools::release("1.1.0"));
    rig.serve("v1.1.0", b"zip bytes", None);
    let _core = downloaded_then(&rig, true);
    assert_mac_cancelled(&rig, "checked");
}

#[test]
fn without_a_cancel_after_the_last_byte_the_file_is_ready() {
    for (rig, dir, name) in file_rigs() {
        rig.serve("v1.1.0", &data(100_000, 9), None);
        let _core = downloaded_then(&rig, false);
        assert_eq!(rig.state(), ready("1.1.0"), "{name}");
        assert!(dir.join(&name).exists(), "{name}");
    }
}

#[test]
fn a_cancel_once_the_file_is_ready_is_too_late() {
    for (rig, dir, name) in file_rigs() {
        rig.serve("v1.1.0", &data(100_000, 10), None);
        let mut core = downloaded_then(&rig, false);
        rig.cancel.store(true, Ordering::SeqCst);
        core.request(Request::Cancel);
        assert_eq!(rig.state(), ready("1.1.0"), "{name}");
        assert!(dir.join(&name).exists(), "{name}");
        assert!(!rig.cancel.load(Ordering::SeqCst), "{name}: flag reset");
    }
}

#[test]
fn a_download_ended_by_a_cancel_that_was_taken_back_is_no_failure() {
    let rig = Rig::new(windows());
    let mut core = rig.core();
    let http = Stoppable::new(core.http.clone(), rig.cancel.clone());
    assert_eq!(core.settle(Ok(None), &http), Event::Cancel);
    assert_eq!(core.error, None);
    let failed = core.settle(Err(Some(Failure::Disk)), &http);
    assert_eq!(failed, Event::DownloadFailed);
    assert_eq!(core.error, Some(Failure::Disk));
}

#[test]
fn progress_is_published_while_downloading() {
    let rig = Rig::new(windows());
    let file = data(3 * toolcrab_fetch::PROGRESS_STEP as usize + 10, 4);
    rig.serve("v1.1.0", &file, None);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    core.request(Request::Install);
    let total = file.len() as u64;
    let progress: Vec<(u64, u64)> = lock(&rig.history)
        .iter()
        .filter_map(|state| match state {
            State::Downloading { done, total, .. } => Some((*done, *total)),
            _ => None,
        })
        .collect();
    assert_eq!(progress.first(), Some(&(0, 0)), "the machine's start");
    assert_eq!(progress.last(), Some(&(total, total)));
    assert!(progress.len() >= 5, "{progress:?}");
    assert!(progress.windows(2).all(|pair| pair[0].0 <= pair[1].0));
}

#[test]
fn later_hides_the_offer_for_a_day() {
    let mut rig = Rig::new(windows());
    rig.settings.every_hours = 1;
    rig.serve("v1.1.0", b"installer", None);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    core.request(Request::Later);
    assert!(rig.status().snoozed);
    assert_eq!(rig.state(), available("1.1.0"));
    let numbered = rig.status().notice;
    rig.at(NOW + 23 * HOUR, &mut core);
    assert!(rig.net.list_requests() > 1, "checks go on");
    assert!(rig.status().snoozed);
    assert_eq!(rig.status().notice, numbered, "no new notice while snoozed");
    rig.at(NOW + SNOOZE - 1, &mut core);
    assert!(rig.status().snoozed);
    rig.at(NOW + SNOOZE, &mut core);
    assert!(!rig.status().snoozed);
    let (number, notice) = rig.status().notice.unwrap();
    assert!(number > numbered.unwrap().0);
    assert_eq!(notice, Notice::Available(v("1.1.0")));
}

#[test]
fn later_does_not_hide_a_newer_version() {
    let rig = Rig::new(windows());
    rig.serve("v1.1.0", b"installer", None);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    core.request(Request::Later);
    rig.serve("v1.2.0", b"installer 2", None);
    core.request(Request::CheckNow);
    assert_eq!(rig.state(), available("1.2.0"));
    assert!(!rig.status().snoozed);
}

#[test]
fn a_clock_set_back_keeps_the_snooze_at_most_a_day_from_then() {
    let rig = Rig::new(windows());
    rig.serve("v1.1.0", b"installer", None);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    core.request(Request::Later);
    let back = NOW - 10 * HOUR;
    rig.at(back, &mut core);
    assert!(rig.status().snoozed);
    assert_eq!(rig.world.saved().snoozed.unwrap().until, back + SNOOZE);
    rig.at(back + SNOOZE - 1, &mut core);
    assert!(rig.status().snoozed);
    rig.at(back + SNOOZE, &mut core);
    assert!(!rig.status().snoozed);
}

#[test]
fn skip_hides_that_version_until_a_newer_one() {
    let rig = Rig::new(windows());
    rig.serve("v1.1.0", b"installer", None);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    core.request(Request::Skip);
    assert_eq!(rig.state(), State::Idle);
    assert_eq!(rig.world.saved().skipped.as_deref(), Some("1.1.0"));
    core.request(Request::CheckNow);
    assert_eq!(rig.state(), State::UpToDate);
    drop(core);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    assert_eq!(rig.state(), State::UpToDate, "skipped across starts");
    rig.serve("v1.2.0", b"installer 2", None);
    core.request(Request::CheckNow);
    assert_eq!(rig.state(), available("1.2.0"));
}

/// The name of `tag`'s AppImage while it waits beside the running one.
fn prepared(tag: &str) -> String {
    prepared_name(&format!("Toolcrab-{}-linux-x86_64.AppImage", v(tag)))
}

/// The names in `dir`, sorted.
fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn ready(version: &str) -> State {
    State::Ready {
        version: v(version),
    }
}

/// An AppImage rig with `file` of v1.1.0 downloaded and waiting for the restart.
fn ready_appimage(file: &[u8]) -> (Rig, Core) {
    let rig = Rig::appimage(b"old appimage");
    rig.serve("v1.1.0", file, None);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    assert_eq!(rig.status().page_only, None);
    core.request(Request::Install);
    assert_eq!(rig.state(), ready("1.1.0"));
    (rig, core)
}

/// The restart failed with `failure`: nothing started, `pending` cleared, the AppImage holds
/// `appimage` and nothing is left beside it.
fn assert_restart_failed(rig: &Rig, failure: Failure, appimage: &[u8]) {
    assert_eq!(
        rig.state(),
        State::InstallFailed {
            version: v("1.1.0")
        }
    );
    assert_eq!(rig.status().error, Some(failure));
    assert_eq!(rig.world.saved().pending, None);
    assert!(rig.world.spawned().is_empty());
    let target = rig.appimage_path();
    assert_eq!(fs::read(&target).unwrap(), appimage);
    assert_eq!(entries(target.parent().unwrap()), ["Toolcrab.AppImage"]);
}

#[test]
fn the_new_appimage_waits_beside_the_old_one_until_the_restart() {
    let file = data(50_000, 5);
    let (rig, mut core) = ready_appimage(&file);
    let target = rig.appimage_path();
    let folder = target.parent().unwrap();
    assert_eq!(
        fs::read(&target).unwrap(),
        b"old appimage",
        "not touched yet"
    );
    assert_eq!(
        entries(folder),
        [prepared("1.1.0"), "Toolcrab.AppImage".into()]
    );
    assert_eq!(fs::read(folder.join(prepared("1.1.0"))).unwrap(), file);
    assert!(!rig.world.updates.exists(), "the cache is not used");
    assert!(rig.world.spawned().is_empty());
    assert_eq!(rig.world.saved().pending, None);

    core.request(Request::Restart);
    assert_eq!(
        rig.state(),
        State::Installing {
            version: v("1.1.0")
        }
    );
    assert_eq!(fs::read(&target).unwrap(), file);
    assert_eq!(
        entries(folder),
        ["Toolcrab.AppImage"],
        "nothing left beside it"
    );
    let spawned = rig.world.spawned();
    assert_eq!(spawned.len(), 1);
    assert_eq!(spawned[0].0, target);
    assert_eq!(spawned[0].1, vec![OsString::from(AFTER_UPDATE_ARG)]);
    assert_eq!(
        spawned[0].2.as_deref(),
        Some("1.1.0"),
        "pending saved first"
    );
}

#[cfg(unix)]
#[test]
fn the_new_appimage_has_the_old_mode_before_the_restart() {
    use std::os::unix::fs::PermissionsExt;
    let rig = Rig::appimage(b"old");
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    fs::set_permissions(rig.appimage_path(), fs::Permissions::from_mode(0o751)).unwrap();
    rig.serve("v1.1.0", b"new appimage", None);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    core.request(Request::Install);
    let waiting = rig.appimage_path().with_file_name(prepared("1.1.0"));
    assert_eq!(mode(&waiting), 0o751);
    core.request(Request::Restart);
    assert_eq!(mode(&rig.appimage_path()), 0o751);
}

/// Writes `bytes` into the file at `path` (it keeps its inode) and sets its modification time.
fn rewrite(path: &Path, bytes: &[u8], modified: SystemTime) {
    let mut file = fs::File::create(path).unwrap();
    io::Write::write_all(&mut file, bytes).unwrap();
    file.set_modified(modified).unwrap();
}

fn modified(path: &Path) -> SystemTime {
    fs::metadata(path).unwrap().modified().unwrap()
}

/// Puts `bytes` beside `path` and renames it to `path`.
fn replace_by_rename(path: &Path, bytes: &[u8], modified: SystemTime) {
    let new = path.with_file_name("by-hand");
    rewrite(&new, bytes, modified);
    fs::rename(&new, path).unwrap();
}

type Change = fn(&Path, &[u8], SystemTime);

#[test]
fn an_appimage_changed_by_hand_before_the_restart_is_not_overwritten() {
    const OLD_LENGTH: &[u8] = b"by hand 1.0!";
    assert_eq!(OLD_LENGTH.len(), b"old appimage".len());
    let later = Duration::from_secs(60);
    let cases: [(&str, &[u8], Duration, Change); 6] = [
        (
            "in place, the old time put back",
            OLD_LENGTH,
            Duration::ZERO,
            rewrite,
        ),
        ("in place, a later time", OLD_LENGTH, later, rewrite),
        (
            "in place, longer",
            b"put there by hand",
            Duration::ZERO,
            rewrite,
        ),
        ("in place, emptied", b"", Duration::ZERO, rewrite),
        (
            "renamed over, the old time",
            OLD_LENGTH,
            Duration::ZERO,
            replace_by_rename,
        ),
        (
            "renamed over, a later time",
            OLD_LENGTH,
            later,
            replace_by_rename,
        ),
    ];
    for (case, content, after, change) in cases {
        let (rig, mut core) = ready_appimage(b"new appimage");
        let target = rig.appimage_path();
        change(&target, content, modified(&target) + after);
        core.request(Request::Restart);
        assert_eq!(rig.status().error, Some(Failure::FileChanged), "{case}");
        assert_restart_failed(&rig, Failure::FileChanged, content);
    }
}

#[test]
fn an_appimage_gone_or_unreadable_at_the_restart_is_not_replaced() {
    for folder in [false, true] {
        let (rig, mut core) = ready_appimage(b"new appimage");
        let target = rig.appimage_path();
        fs::remove_file(&target).unwrap();
        if folder {
            fs::create_dir(&target).unwrap();
        }
        core.request(Request::Restart);
        assert_eq!(rig.status().error, Some(Failure::FileChanged));
        assert!(rig.world.spawned().is_empty());
        assert_eq!(target.is_dir(), folder);
        assert_eq!(target.exists(), folder);
    }
}

#[test]
fn an_appimage_missing_at_the_start_is_not_replaced() {
    let rig = Rig::appimage(b"old appimage");
    rig.serve("v1.1.0", b"new appimage", None);
    let target = rig.appimage_path();
    fs::remove_file(&target).unwrap();
    let mut core = rig.core();
    fs::write(&target, b"old appimage").unwrap();
    core.request(Request::CheckNow);
    core.request(Request::Install);
    assert_eq!(rig.state(), ready("1.1.0"));
    core.request(Request::Restart);
    assert_restart_failed(&rig, Failure::FileChanged, b"old appimage");
}

#[test]
fn an_appimage_with_the_same_content_is_updated_whatever_its_metadata() {
    let changes: [(&str, Change); 2] = [("touched", rewrite), ("copied over", replace_by_rename)];
    for (case, change) in changes {
        let (rig, mut core) = ready_appimage(b"new appimage");
        let target = rig.appimage_path();
        let later = modified(&target) + Duration::from_secs(60);
        change(&target, b"old appimage", later);
        core.request(Request::Restart);
        assert_eq!(rig.status().error, None, "{case}");
        assert_eq!(fs::read(&target).unwrap(), b"new appimage", "{case}");
    }
}

#[test]
fn a_prepared_file_gone_or_altered_at_the_restart_is_not_started() {
    let file = data(10_000, 6);
    let mut flipped = file.clone();
    flipped[5_000] ^= 1;
    let mut longer = file.clone();
    longer.push(0);
    let cases: [(&str, Option<&[u8]>); 5] = [
        ("gone", None),
        ("one byte changed", Some(&flipped)),
        ("cut short", Some(&file[..9_999])),
        ("one byte more", Some(&longer)),
        ("empty", Some(b"")),
    ];
    for (case, content) in cases {
        let (rig, mut core) = ready_appimage(&file);
        let waiting = rig.appimage_path().with_file_name(prepared("1.1.0"));
        match content {
            Some(content) => fs::write(&waiting, content).unwrap(),
            None => fs::remove_file(&waiting).unwrap(),
        }
        core.request(Request::Restart);
        assert_eq!(rig.status().error, Some(Failure::Damaged), "{case}");
        assert_restart_failed(&rig, Failure::Damaged, b"old appimage");
    }
}

/// Decision record: `docs/adr/0100-tests-make-writes-fail.md`.
#[test]
fn a_rename_that_fails_is_install_failed_and_clears_pending() {
    let (rig, mut core) = ready_appimage(b"new appimage");
    let target = rig.appimage_path();
    lock(&rig.world.rename_fails_to).insert(target.clone());
    core.request(Request::Restart);
    assert_eq!(
        rig.state(),
        State::InstallFailed {
            version: v("1.1.0")
        }
    );
    assert_eq!(rig.status().error, Some(Failure::Disk));
    assert_eq!(rig.world.saved().pending, None);
    assert!(rig.world.spawned().is_empty());
    assert_eq!(fs::read(&target).unwrap(), b"old appimage");
    assert_eq!(entries(target.parent().unwrap()), ["Toolcrab.AppImage"]);
}

#[test]
fn a_new_appimage_that_cannot_start_is_install_failed() {
    let (rig, mut core) = ready_appimage(b"new appimage");
    rig.world.spawn_fails.store(true, Ordering::SeqCst);
    core.request(Request::Restart);
    assert_eq!(rig.status().error, Some(Failure::StartFailed));
    assert_eq!(rig.world.saved().pending, None);
    assert_eq!(
        entries(rig.appimage_path().parent().unwrap()),
        ["Toolcrab.AppImage"]
    );
}

#[test]
fn cancel_skip_and_later_after_ready_leave_the_appimage_alone() {
    let (rig, mut core) = ready_appimage(b"new appimage");
    let folder = rig.appimage_path().parent().unwrap().to_path_buf();
    for request in [Request::Cancel, Request::Skip, Request::Later] {
        core.request(request);
        assert_eq!(rig.state(), ready("1.1.0"), "{request:?}");
        assert_eq!(fs::read(rig.appimage_path()).unwrap(), b"old appimage");
        assert_eq!(
            entries(&folder),
            [prepared("1.1.0"), "Toolcrab.AppImage".into()]
        );
    }
    assert!(rig.status().snoozed);
    assert_eq!(rig.world.saved().skipped, None);
    core.request(Request::Restart);
    assert_eq!(fs::read(rig.appimage_path()).unwrap(), b"new appimage");
    assert_eq!(entries(&folder), ["Toolcrab.AppImage"]);
}

#[test]
fn at_the_start_only_the_cached_release_part_stays_beside_the_appimage() {
    let rig = Rig::appimage(b"old appimage");
    let file = data(30_000, 7);
    rig.serve("v1.1.0", &file, None);
    rig.core().request(Request::CheckNow);
    let folder = rig.appimage_path().parent().unwrap().to_path_buf();
    let mine = [
        prepared("1.1.0"),
        part_name(&prepared("1.0.5")),
        prepared("1.0.5"),
    ];
    for name in &mine {
        fs::write(folder.join(name), b"x").unwrap();
    }
    fs::write(folder.join(part_name(&prepared("1.1.0"))), &file[..10_000]).unwrap();
    let theirs = [".hidden", ".toolcrab-update", "Other.AppImage", "notes.txt"];
    for name in theirs {
        fs::write(folder.join(name), b"user").unwrap();
    }

    let mut core = rig.core();
    let mut expected: Vec<String> = theirs.iter().map(|name| name.to_string()).collect();
    expected.push(part_name(&prepared("1.1.0")));
    expected.push("Toolcrab.AppImage".into());
    expected.sort();
    assert_eq!(entries(&folder), expected);
    assert_eq!(
        rig.state(),
        State::Idle,
        "the download is not taken as ready"
    );

    core.request(Request::CheckNow);
    core.request(Request::Install);
    assert_eq!(rig.state(), ready("1.1.0"));
    let url = rig.asset_url("v1.1.0");
    assert_eq!(
        rig.net.gets(),
        vec![(url, Some(10_000))],
        "the part resumes"
    );
    core.request(Request::Restart);
    assert_eq!(fs::read(rig.appimage_path()).unwrap(), file);
    let mut expected: Vec<String> = theirs.iter().map(|name| name.to_string()).collect();
    expected.push("Toolcrab.AppImage".into());
    expected.sort();
    assert_eq!(entries(&folder), expected);
}

#[test]
fn at_the_start_after_an_update_or_in_a_closed_folder_nothing_of_ours_stays() {
    for updated in [true, false] {
        let mut rig = Rig::appimage(b"new appimage");
        rig.serve("v1.1.0", b"new appimage", None);
        rig.core().request(Request::CheckNow);
        let folder = rig.appimage_path().parent().unwrap().to_path_buf();
        if updated {
            rig.running = v("1.1.0");
            let mut saved = rig.world.saved();
            saved.pending = Some("1.1.0".into());
            *lock(&rig.world.saved) = Some(saved);
        } else {
            lock(&rig.world.not_writable).insert(folder.clone());
        }
        fs::write(folder.join(prepared("1.1.0")), b"x").unwrap();
        fs::write(folder.join(part_name(&prepared("1.1.0"))), b"x").unwrap();
        fs::write(folder.join("notes.txt"), b"user").unwrap();
        let _core = rig.core();
        assert_eq!(
            entries(&folder),
            ["Toolcrab.AppImage", "notes.txt"],
            "updated: {updated}"
        );
    }
}

#[test]
fn a_newer_release_replaces_the_prepared_file_of_an_older_one() {
    let (rig, core) = ready_appimage(b"appimage 1.1.0");
    drop(core);
    let folder = rig.appimage_path().parent().unwrap().to_path_buf();
    fs::write(folder.join(part_name(&prepared("1.1.0"))), b"appimage").unwrap();
    let file = data(20_000, 8);
    rig.serve("v1.2.0", &file, None);
    let mut core = rig.core();
    assert_eq!(
        entries(&folder),
        [part_name(&prepared("1.1.0")), "Toolcrab.AppImage".into()]
    );
    core.request(Request::CheckNow);
    core.request(Request::Install);
    assert_eq!(rig.state(), ready("1.2.0"));
    assert_eq!(
        entries(&folder),
        [prepared("1.2.0"), "Toolcrab.AppImage".into()]
    );
    core.request(Request::Restart);
    assert_eq!(fs::read(rig.appimage_path()).unwrap(), file);
    assert_eq!(entries(&folder), ["Toolcrab.AppImage"]);
}

#[test]
fn an_appimage_in_a_folder_that_cannot_be_written_only_opens_the_page() {
    let mut rig = Rig::appimage(b"old");
    rig.settings.automatic = true;
    rig.serve("v1.1.0", b"new", None);
    let folder = rig.appimage_path().parent().unwrap().to_path_buf();
    lock(&rig.world.not_writable).insert(folder);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    assert_eq!(rig.state(), available("1.1.0"));
    assert_eq!(rig.status().page_only, Some(PageReason::NotWritable));
    core.request(Request::Install);
    assert!(rig.net.gets().is_empty());
}

#[test]
fn a_pending_update_that_runs_is_updated_and_the_cache_emptied() {
    for running in ["1.1.0", "1.2.0"] {
        let mut rig = Rig::new(windows());
        rig.running = v(running);
        *lock(&rig.world.saved) = Some(Saved {
            pending: Some("1.1.0".into()),
            ..Saved::default()
        });
        fs::create_dir_all(&rig.world.updates).unwrap();
        fs::write(
            rig.world
                .updates
                .join("Toolcrab-1.1.0-windows-x64-setup.exe"),
            b"x",
        )
        .unwrap();
        fs::write(rig.world.updates.join(INSTALL_LOG), b"log").unwrap();
        let _core = rig.core();
        assert_eq!(
            rig.state(),
            State::Updated {
                version: v("1.1.0")
            },
            "{running}"
        );
        assert_eq!(notice(&rig), Some(Notice::Updated(v("1.1.0"))));
        assert_eq!(rig.world.saved().pending, None);
        assert_eq!(fs::read_dir(&rig.world.updates).unwrap().count(), 0);
    }
}

#[test]
fn a_pending_update_that_did_not_take_is_install_failed() {
    for running in ["1.0.0", "0.9.0"] {
        let mut rig = Rig::new(windows());
        rig.running = v(running);
        *lock(&rig.world.saved) = Some(Saved {
            pending: Some("1.1.0".into()),
            ..Saved::default()
        });
        fs::create_dir_all(&rig.world.updates).unwrap();
        fs::write(rig.world.updates.join(INSTALL_LOG), b"log").unwrap();
        let _core = rig.core();
        assert_eq!(
            rig.state(),
            State::InstallFailed {
                version: v("1.1.0")
            },
            "{running}"
        );
        assert_eq!(notice(&rig), Some(Notice::InstallFailed(v("1.1.0"))));
        assert_eq!(rig.world.saved().pending, None);
        assert!(
            rig.world.updates.join(INSTALL_LOG).exists(),
            "the log stays"
        );
    }
}

#[test]
fn at_the_start_only_the_cached_release_file_stays_in_the_cache() {
    let rig = Rig::new(windows());
    let release = Release {
        version: v("1.1.0"),
        tag: "v1.1.0".into(),
        page_url: "https://x.test".into(),
        notes: String::new(),
        published_at: None,
        assets: vec![
            crate::release::Asset {
                name: "Toolcrab-1.1.0-windows-x64-setup.exe".into(),
                size: 3,
                url: "https://x.test/a".into(),
            },
            crate::release::Asset {
                name: SUMS_NAME.into(),
                size: 3,
                url: "https://x.test/s".into(),
            },
        ],
    };
    *lock(&rig.world.saved) = Some(Saved {
        release: Some(SavedRelease::of(
            &release,
            &[SUMS_NAME, "Toolcrab-1.1.0-windows-x64-setup.exe"],
        )),
        ..Saved::default()
    });
    let dir = &rig.world.updates;
    fs::create_dir_all(dir.join("leftover")).unwrap();
    for name in [
        "Toolcrab-1.1.0-windows-x64-setup.exe",
        "Toolcrab-1.1.0-windows-x64-setup.exe.part",
        "Toolcrab-1.0.5-windows-x64-setup.exe",
        "Toolcrab-1.0.5-windows-x64-setup.exe.part",
        INSTALL_LOG,
    ] {
        fs::write(dir.join(name), b"x").unwrap();
    }
    let _core = rig.core();
    let mut left: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(
        left,
        [
            "Toolcrab-1.1.0-windows-x64-setup.exe",
            "Toolcrab-1.1.0-windows-x64-setup.exe.part",
            INSTALL_LOG,
        ]
    );
}

#[test]
fn a_new_download_drops_the_files_of_another_version() {
    let rig = Rig::new(windows());
    rig.serve("v1.2.0", b"installer", None);
    fs::create_dir_all(&rig.world.updates).unwrap();
    let old = rig
        .world
        .updates
        .join("Toolcrab-1.1.0-windows-x64-setup.exe");
    let mut core = rig.core();
    fs::write(&old, b"old").unwrap();
    core.request(Request::CheckNow);
    core.request(Request::Install);
    assert!(!old.exists());
    assert!(
        rig.world
            .updates
            .join("Toolcrab-1.2.0-windows-x64-setup.exe")
            .exists()
    );
}

#[test]
fn an_unmanaged_copy_makes_no_request_whatever_is_asked() {
    let rig = Rig::new(ProgramFacts {
        debug_build: true,
        ..windows()
    });
    rig.net.list([ok(list(&[release("v1.1.0", &[])]))]);
    let mut core = rig.core();
    assert_eq!(core.wait_secs(), None);
    for request in [
        Request::CheckNow,
        Request::Install,
        Request::Later,
        Request::Skip,
        Request::Restart,
        Request::Cancel,
    ] {
        core.request(request);
    }
    for hours in [0, 1, 24, 1000] {
        rig.at(NOW + 30 + hours * HOUR, &mut core);
    }
    assert!(rig.net.texts().is_empty());
    assert!(rig.net.gets().is_empty());
    assert!(rig.world.spawned().is_empty());
    assert_eq!(rig.world.loads.load(Ordering::SeqCst), 0);
    assert_eq!(rig.world.saves.load(Ordering::SeqCst), 0);
    let status = rig.status();
    assert_eq!(status.state, State::Idle);
    assert_eq!(status.offer, None);
    assert_eq!(status.page_only, Some(PageReason::Manual));
}

#[test]
fn the_loop_runs_requests_and_the_timer_until_the_worker_is_gone() {
    let rig = Rig::new(windows());
    rig.serve("v1.1.0", b"installer", None);
    let (sender, messages) = mpsc::channel();
    sender.send(Message::Request(Request::CheckNow)).unwrap();
    drop(sender);
    run(rig.core(), &messages);
    assert_eq!(rig.net.list_requests(), 1, "at once, without the timer");
    assert_eq!(rig.state(), available("1.1.0"));

    let rig = Rig::new(windows());
    rig.serve("v1.1.0", b"installer", None);
    rig.world.timeouts.store(1, Ordering::SeqCst);
    let (_sender, messages) = mpsc::channel();
    run(rig.core(), &messages);
    assert_eq!(rig.world.now(), NOW + 30, "slept until the first check");
    assert_eq!(rig.net.list_requests(), 1);

    let rig = Rig::new(windows());
    let (sender, messages) = mpsc::channel();
    sender
        .send(Message::Settings(Settings {
            check: false,
            ..SETTINGS
        }))
        .unwrap();
    rig.world.timeouts.store(3, Ordering::SeqCst);
    run(rig.core(), &messages);
    assert_eq!(rig.net.list_requests(), 0, "turned off before the timer");
}

#[test]
fn a_worker_publishes_its_status_from_its_thread() {
    let rig = Rig::new(windows());
    rig.serve("v1.1.0", b"installer", None);
    let (tx, rx) = mpsc::channel();
    let on_change: OnChange = Arc::new(move || {
        let _ = tx.send(());
    });
    let config = Config {
        facts: windows(),
        running: v("1.0.0"),
        arch: Arch::X64,
        source: Source {
            api_base: "https://api.test".into(),
            repo: "toolcrab/toolcrab",
        },
        settings: SETTINGS,
        after_update: false,
    };
    let worker = Worker::start(
        config,
        Box::new(FakeHttp(rig.net.clone())),
        Box::new(RealishSystem(FakeSystem(rig.world.clone()))),
        on_change,
    )
    .unwrap();
    worker.request(Request::CheckNow);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while worker.status().state != available("1.1.0") {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(rx.recv_timeout(left).is_ok(), "no status change");
    }
}

/// The fake world with a real wait, for a test on a real thread.
struct RealishSystem(FakeSystem);

impl System for RealishSystem {
    fn now(&self) -> u64 {
        self.0.now()
    }
    fn load(&self) -> Saved {
        self.0.load()
    }
    fn save(&self, saved: &Saved) {
        self.0.save(saved)
    }
    fn updates_dir(&self) -> PathBuf {
        self.0.updates_dir()
    }
    fn identity(&self, path: &Path) -> Option<FileId> {
        self.0.identity(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.0.rename(from, to)
    }
    fn writable(&self, dir: &Path) -> bool {
        self.0.writable(dir)
    }
    fn tools(&self) -> &dyn Tools {
        self.0.tools()
    }
    fn spawn_detached(&self, program: &Path, args: &[OsString]) -> Result<(), String> {
        self.0.spawn_detached(program, args)
    }
    fn wait(
        &self,
        messages: &Receiver<Message>,
        _: Option<u64>,
    ) -> Result<Message, RecvTimeoutError> {
        messages.recv().map_err(|_| RecvTimeoutError::Disconnected)
    }
}

#[test]
fn launch_has_nothing_to_run_for_the_page() {
    let plan = Plan::OpenPage {
        url: "https://x.test".into(),
        reason: PageReason::Manual,
    };
    assert_eq!(launch(&plan, Path::new("a"), Path::new("b")), None);
}

#[test]
fn the_state_file_round_trips_and_a_broken_or_newer_one_is_empty() {
    let dir = TempDir::new();
    let path = dir.0.join("state").join("update.json");
    assert_eq!(load_file(&path), Saved::default(), "missing");
    let saved = Saved {
        last_check: Some(NOW),
        etag: Some("\"e\"".into()),
        checked_on: Some("1.0.0".into()),
        release: None,
        skipped: Some("1.0.5".into()),
        snoozed: Some(Snooze {
            version: "1.1.0".into(),
            until: NOW + SNOOZE,
        }),
        pending: Some("1.1.0".into()),
        own_hidden_name: true,
    };
    save_file(&path, &saved).unwrap();
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("\"version\": 1")
    );
    assert_eq!(load_file(&path), saved);
    for broken in [
        "{not json".to_string(),
        r#"{"version":2,"last_check":5}"#.to_string(),
        r#"{"version":1,"last_check":"soon"}"#.to_string(),
        String::new(),
    ] {
        let _ = fs::remove_file(path.with_extension("json.broken"));
        fs::write(&path, &broken).unwrap();
        assert_eq!(load_file(&path), Saved::default(), "{broken}");
        assert!(!path.exists(), "moved aside: {broken}");
    }
}

/// A version bump of this store needs a migration path first.
#[test]
fn a_file_written_by_a_release_still_loads() {
    const FIXTURE: &str = include_str!("fixtures/update_v1.json");
    let dir = TempDir::new();
    let path = dir.0.join("update.json");
    fs::write(&path, FIXTURE).unwrap();
    let saved = load_file(&path);
    assert_ne!(saved, Saved::default(), "the file was read");
    let release = saved.release.as_ref().unwrap();
    assert_eq!(release.assets.len(), 2);
    assert!(release.notes.contains("Нова вкладка"));
    assert_eq!(saved.snoozed.as_ref().unwrap().until, 1795702953);
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1, "no .broken file");
    save_file(&path, &saved).unwrap();
    assert_eq!(load_file(&path), saved);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&fs::read_to_string(&path).unwrap()).unwrap(),
        serde_json::from_str::<serde_json::Value>(FIXTURE).unwrap(),
        "every field of the file is read and written back"
    );
}

#[test]
fn the_real_probe_tells_a_writable_folder_from_a_missing_one() {
    let dir = TempDir::new();
    assert!(writable(&dir.0));
    assert_eq!(
        fs::read_dir(&dir.0).unwrap().count(),
        0,
        "the probe is removed"
    );
    assert!(!writable(&dir.0.join("missing")));
}

fn real_system(dir: &TempDir) -> RealSystem {
    RealSystem::new(&toolcrab_platform::AppDirs {
        config: dir.0.clone(),
        data: dir.0.clone(),
        state: dir.0.clone(),
        cache: dir.0.clone(),
        runtime: None,
    })
}

#[test]
fn the_real_identity_is_the_content_alone() {
    let dir = TempDir::new();
    let system = real_system(&dir);
    let path = dir.0.join("Toolcrab.AppImage");
    let at = |secs| UNIX_EPOCH + Duration::from_secs(secs);
    assert_eq!(system.identity(&path), None, "missing");
    assert_eq!(system.identity(&dir.0), None, "a folder");
    let content = data(100_000, 1);
    rewrite(&path, &content, at(1_000_000_000));
    let first = system.identity(&path).unwrap();
    assert_eq!(first.sha256.as_slice(), Sha256::digest(&content).as_slice());
    assert_eq!(system.identity(&path), Some(first), "only read");

    for index in [0, 50_000, 99_999] {
        let mut flipped = content.clone();
        flipped[index] ^= 1;
        rewrite(&path, &flipped, at(1_000_000_000));
        assert_ne!(system.identity(&path), Some(first), "byte {index}");
    }
    replace_by_rename(&path, &content, at(2_000_000_000));
    assert_eq!(system.identity(&path), Some(first), "the same bytes again");
    fs::write(&path, b"").unwrap();
    let empty = system.identity(&path).unwrap();
    assert_eq!(empty.sha256.as_slice(), Sha256::digest(b"").as_slice());
}

#[test]
fn a_file_that_changes_while_it_is_read_has_no_identity() {
    let id = FileId { sha256: [1; 32] };
    let old = system::Stamp {
        device: 7,
        inode: 1,
        len: 10,
        modified: Some(UNIX_EPOCH),
        changed: Some((5, 100)),
    };
    let read = |after: Option<system::Stamp>, id| {
        let mut stamps = [Some(old), after].into_iter();
        system::steady(|| stamps.next().unwrap(), || id)
    };
    assert_eq!(read(Some(old), Some(id)), Some(id), "steady");
    assert_eq!(read(Some(old), None), None, "cannot be read");
    assert_eq!(read(None, Some(id)), None, "gone after the read");
    assert_eq!(system::steady(|| None, || Some(id)), None, "no file");
    let changes = [
        ("device", system::Stamp { device: 8, ..old }),
        ("inode", system::Stamp { inode: 2, ..old }),
        ("length", system::Stamp { len: 11, ..old }),
        (
            "modification time",
            system::Stamp {
                modified: Some(UNIX_EPOCH + Duration::from_nanos(100)),
                ..old
            },
        ),
        (
            "change time alone, as after a restored modification time",
            system::Stamp {
                changed: Some((5, 101)),
                ..old
            },
        ),
    ];
    for (what, after) in changes {
        assert_eq!(read(Some(after), Some(id)), None, "{what}");
    }
}

#[test]
fn the_outcome_line_names_the_versions_install_and_failure() {
    let running = v("0.1.2");
    let checked = |offer: Option<Version>| Event::Checked {
        offer,
        automatic: false,
    };
    assert_eq!(
        outcome_line(
            &checked(Some(v("0.1.3"))),
            &running,
            &Install::MacApp(MacApp {
                bundle: "/Applications/Toolcrab.app".into(),
                in_place: true,
            }),
            None
        ),
        "update: checked, running 0.1.2, latest 0.1.3, mac app"
    );
    assert_eq!(
        outcome_line(&checked(None), &running, &Install::Deb, None),
        "update: checked, running 0.1.2, latest none newer, deb package"
    );
    let image = Install::AppImage("/home/alice/Toolcrab.AppImage".into());
    let failed = outcome_line(
        &Event::CheckFailed,
        &running,
        &image,
        Some(Failure::Offline),
    );
    assert_eq!(failed, "update: check failed: Offline");
    assert_eq!(
        outcome_line(&Event::DownloadFailed, &running, &image, None),
        "update: download failed: unknown"
    );
    assert_eq!(
        outcome_line(&Event::Downloaded, &running, &image, None),
        "update: downloaded"
    );
    let checked_image = outcome_line(&checked(None), &running, &image, None);
    assert!(checked_image.ends_with(", appimage") && !checked_image.contains("alice"));
}

/// An app bundle at `app` whose executable holds `mark`.
fn write_app(app: &Path, mark: &str) {
    let macos = app.join("Contents").join("MacOS");
    fs::create_dir_all(&macos).unwrap();
    fs::write(macos.join("toolcrab"), mark).unwrap();
}

/// The mark of the app bundle at `app`; `None` when there is none.
fn app_mark(app: &Path) -> Option<String> {
    fs::read_to_string(app.join("Contents").join("MacOS").join("toolcrab")).ok()
}

/// The hidden name of `Toolcrab.app`.
const OLD: &str = ".toolcrab-old-Toolcrab";

fn mac_stage() -> String {
    prepared_name("Toolcrab-1.1.0-macos-arm64")
}

/// A Mac rig whose tools answer as `tools`, with v1.1.0 offered and its download asked for.
fn mac_downloaded(tools: FakeTools) -> (Rig, Core) {
    mac_downloaded_with(tools, |_| {})
}

/// `mac_downloaded`, with `prepare` run on the rig before the service starts.
fn mac_downloaded_with(tools: FakeTools, prepare: impl FnOnce(&Rig)) -> (Rig, Core) {
    let rig = Rig::mac_app(tools);
    rig.serve("v1.1.0", b"zip bytes", None);
    prepare(&rig);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    assert_eq!(rig.status().page_only, None);
    core.request(Request::Install);
    (rig, core)
}

#[test]
fn a_mac_app_unpacks_and_checks_the_new_app_beside_the_old_one_before_the_restart() {
    let (rig, _core) = mac_downloaded(FakeTools::release("1.1.0"));
    assert_eq!(rig.state(), ready("1.1.0"));
    let folder = rig.dir.0.join("Applications");
    assert_eq!(entries(&folder), [mac_stage(), APP_NAME.to_string()]);
    assert_eq!(
        app_mark(&folder.join(mac_stage()).join(APP_NAME)).as_deref(),
        Some("new")
    );
    assert_eq!(
        app_mark(&rig.mac_app_path()).as_deref(),
        Some("old"),
        "not touched yet"
    );
    assert!(
        entries(&rig.world.updates).is_empty(),
        "the zip is gone once unpacked"
    );
    let tools = &rig.world.tools;
    assert_eq!(
        tools.programs(),
        [
            bundle::DITTO,
            bundle::XATTR,
            bundle::PLUTIL,
            bundle::PLUTIL,
            bundle::CODESIGN,
            bundle::SPCTL
        ]
    );
    assert!(rig.world.spawned().is_empty());
}

#[test]
fn the_restart_swaps_the_mac_app_and_opens_the_new_one() {
    let (mut rig, mut core) = mac_downloaded(FakeTools::release("1.1.0"));
    core.request(Request::Restart);
    assert_eq!(
        rig.state(),
        State::Installing {
            version: v("1.1.0")
        }
    );
    let target = rig.mac_app_path();
    let folder = target.parent().unwrap();
    assert_eq!(app_mark(&target).as_deref(), Some("new"));
    assert_eq!(entries(folder), [OLD, APP_NAME]);
    assert_eq!(
        app_mark(&folder.join(OLD)).as_deref(),
        Some("old"),
        "kept while it runs"
    );
    let checks = rig.world.tools.programs();
    assert_eq!(
        checks[checks.len() - 4..],
        [
            bundle::PLUTIL,
            bundle::PLUTIL,
            bundle::CODESIGN,
            bundle::SPCTL
        ],
        "checked again just before the swap"
    );
    let spawned = rig.world.spawned();
    assert_eq!(spawned.len(), 1);
    assert_eq!(spawned[0].0, PathBuf::from("/usr/bin/open"));
    assert_eq!(
        spawned[0].1,
        [
            OsString::from("-n"),
            target.clone().into_os_string(),
            OsString::from("--args"),
            OsString::from(AFTER_UPDATE_ARG)
        ]
    );
    assert_eq!(
        spawned[0].2.as_deref(),
        Some("1.1.0"),
        "pending saved first"
    );

    drop(core);
    rig.running = v("1.1.0");
    let _core = rig.core();
    assert_eq!(
        rig.state(),
        State::Updated {
            version: v("1.1.0")
        }
    );
    assert_eq!(entries(folder), [APP_NAME.to_string()]);
    assert_eq!(app_mark(&target).as_deref(), Some("new"));
}

/// The download of v1.1.0 failed with `failure`: the installed app is untouched and nothing is
/// left beside it or in the cache.
fn assert_mac_download_failed(tools: FakeTools, failure: Failure) {
    let (rig, _core) = mac_downloaded(tools);
    assert_eq!(
        rig.state(),
        State::DownloadFailed {
            version: v("1.1.0")
        },
        "{failure:?}"
    );
    assert_eq!(rig.status().error, Some(failure));
    assert_eq!(app_mark(&rig.mac_app_path()).as_deref(), Some("old"));
    assert_eq!(entries(&rig.dir.0.join("Applications")), [APP_NAME]);
    assert!(entries(&rig.world.updates).is_empty());
    assert!(rig.world.spawned().is_empty());
}

#[test]
fn a_new_mac_app_that_fails_a_check_is_removed_and_the_old_one_stays() {
    let release = || FakeTools::release("1.1.0");
    let cases = [
        (
            "signature",
            FakeTools {
                codesign_ok: false,
                ..release()
            },
        ),
        (
            "another bundle id",
            FakeTools {
                bundle_id: Some("com.other.App".into()),
                ..release()
            },
        ),
        (
            "an older version",
            FakeTools {
                version: Some("1.0.0".into()),
                ..release()
            },
        ),
        (
            "a newer version",
            FakeTools {
                version: Some("1.2.0".into()),
                ..release()
            },
        ),
        (
            "gatekeeper",
            FakeTools {
                spctl_ok: false,
                ..release()
            },
        ),
        (
            "no app in the zip",
            FakeTools {
                unpacks_app: false,
                ..release()
            },
        ),
    ];
    for (_why, tools) in cases {
        assert_mac_download_failed(tools, Failure::Unverified);
    }
}

#[test]
fn a_zip_ditto_cannot_unpack_is_a_disk_failure() {
    assert_mac_download_failed(
        FakeTools {
            ditto_ok: false,
            ..FakeTools::release("1.1.0")
        },
        Failure::Disk,
    );
}

#[test]
fn a_damaged_mac_download_never_reaches_the_tools() {
    let rig = Rig::mac_app(FakeTools::release("1.1.0"));
    rig.serve("v1.1.0", b"zip bytes", None);
    lock(&rig.net.files).insert(rig.asset_url("v1.1.0"), b"zip bytez".to_vec());
    let mut core = rig.core();
    core.request(Request::CheckNow);
    core.request(Request::Install);
    assert_eq!(rig.status().error, Some(Failure::Damaged));
    assert!(rig.world.tools.programs().is_empty());
    assert_eq!(app_mark(&rig.mac_app_path()).as_deref(), Some("old"));
}

/// The restart failed with `failure`: nothing started, `pending` cleared.
fn assert_mac_restart_failed(rig: &Rig, failure: Failure) {
    assert_eq!(
        rig.state(),
        State::InstallFailed {
            version: v("1.1.0")
        }
    );
    assert_eq!(rig.status().error, Some(failure));
    assert_eq!(rig.world.saved().pending, None);
    assert!(rig.world.spawned().is_empty());
}

#[test]
fn a_new_mac_app_changed_before_the_restart_is_not_swapped_in() {
    let (rig, mut core) = mac_downloaded(FakeTools::release("1.1.0"));
    let staged = rig
        .dir
        .0
        .join("Applications")
        .join(mac_stage())
        .join(APP_NAME);
    fs::remove_dir_all(&staged).unwrap();
    core.request(Request::Restart);
    assert_mac_restart_failed(&rig, Failure::Unverified);
    assert_eq!(app_mark(&rig.mac_app_path()).as_deref(), Some("old"));
    assert_eq!(entries(&rig.dir.0.join("Applications")), [APP_NAME]);
}

#[test]
fn an_installed_mac_app_that_cannot_be_moved_aside_is_not_replaced() {
    let (rig, mut core) = mac_downloaded(FakeTools::release("1.1.0"));
    fs::remove_dir_all(rig.mac_app_path()).unwrap();
    core.request(Request::Restart);
    assert_mac_restart_failed(&rig, Failure::NotReplaced);
    assert!(
        entries(&rig.dir.0.join("Applications")).is_empty(),
        "the new app went with its folder"
    );
}

#[test]
fn a_mac_app_that_cannot_be_moved_aside_stays_in_its_place() {
    let (rig, mut core) = mac_downloaded(FakeTools::release("1.1.0"));
    let folder = rig.dir.0.join("Applications");
    lock(&rig.world.rename_fails_to).insert(folder.join(OLD));
    core.request(Request::Restart);
    assert_mac_restart_failed(&rig, Failure::NotReplaced);
    assert_eq!(app_mark(&rig.mac_app_path()).as_deref(), Some("old"));
    assert_eq!(entries(&folder), [APP_NAME], "the new app is removed");
}

/// A restart into v1.1.0 that could put neither the new app in place nor the installed one back.
fn mac_stranded() -> (Rig, Core) {
    let (rig, mut core) = mac_downloaded(FakeTools::release("1.1.0"));
    lock(&rig.world.rename_fails_to).insert(rig.mac_app_path());
    core.request(Request::Restart);
    (rig, core)
}

#[track_caller]
fn assert_mac_stranded(rig: &Rig) {
    assert_mac_restart_failed(rig, Failure::Stranded);
    let folder = rig.dir.0.join("Applications");
    assert_eq!(entries(&folder), [OLD.to_string(), mac_stage()]);
    assert_eq!(app_mark(&folder.join(OLD)).as_deref(), Some("old"));
}

fn try_the_update_again(core: &mut Core) {
    for request in [Request::CheckNow, Request::Install, Request::Restart] {
        core.request(request);
    }
}

#[test]
fn a_mac_app_that_cannot_be_put_back_is_stranded_under_its_hidden_name() {
    let (rig, _core) = mac_stranded();
    assert_mac_stranded(&rig);
}

#[test]
fn a_stranded_mac_app_survives_another_failed_update() {
    let (rig, mut core) = mac_stranded();
    try_the_update_again(&mut core);
    assert_eq!(rig.net.gets().len(), 2, "downloaded again");
    assert_mac_stranded(&rig);
}

#[test]
fn an_update_after_a_stranded_one_fills_the_empty_place() {
    let (rig, mut core) = mac_stranded();
    lock(&rig.world.rename_fails_to).clear();
    try_the_update_again(&mut core);
    assert_eq!(
        rig.state(),
        State::Installing {
            version: v("1.1.0")
        }
    );
    assert_eq!(rig.status().error, None);
    assert_eq!(app_mark(&rig.mac_app_path()).as_deref(), Some("new"));
    let old = rig.dir.0.join("Applications").join(OLD);
    assert_eq!(app_mark(&old).as_deref(), Some("old"), "kept while it runs");
}

#[test]
fn a_swapped_mac_app_that_cannot_be_opened_is_install_failed_but_stays_new() {
    let (rig, mut core) = mac_downloaded(FakeTools::release("1.1.0"));
    rig.world.spawn_fails.store(true, Ordering::SeqCst);
    core.request(Request::Restart);
    assert_eq!(rig.status().error, Some(Failure::StartFailed));
    assert_eq!(app_mark(&rig.mac_app_path()).as_deref(), Some("new"));
}

#[test]
fn a_mac_app_that_cannot_update_in_place_only_opens_the_page() {
    let mut rig = Rig::mac_app(FakeTools::release("1.1.0"));
    rig.facts.bundle = Some(BundleFacts::default());
    rig.serve("v1.1.0", b"zip bytes", None);
    let mut core = rig.core();
    core.request(Request::CheckNow);
    assert_eq!(rig.state(), available("1.1.0"));
    assert_eq!(rig.status().page_only, Some(PageReason::AppLocation));
    core.request(Request::Install);
    assert_eq!(rig.state(), available("1.1.0"));
    assert!(rig.world.tools.programs().is_empty());
}

#[test]
fn a_leftover_from_an_interrupted_mac_update_is_removed_at_the_start() {
    let rig = Rig::mac_app(FakeTools::release("1.1.0"));
    let folder = rig.dir.0.join("Applications");
    write_app(&folder.join(OLD), "older");
    write_app(&folder.join(mac_stage()).join(APP_NAME), "half");
    fs::write(folder.join("Other.txt"), "keep").unwrap();
    let _core = rig.core();
    assert_eq!(entries(&folder), ["Other.txt", APP_NAME]);
}

/// A release up to 0.5.0 updated the app to v1.1.0 and started it: the app it replaced is under
/// the shared hidden name.
fn updated_by_an_older_release() -> Rig {
    let mut rig = Rig::mac_app(FakeTools::release("1.1.0"));
    let old = rig.mac_app_path().with_file_name(SHARED_HIDDEN_NAME);
    write_app(&old, "older");
    *lock(&rig.world.saved) = Some(Saved {
        pending: Some("1.1.0".into()),
        ..Saved::default()
    });
    rig.running = v("1.1.0");
    rig.after_update = true;
    rig
}

#[test]
fn an_update_by_an_older_release_leaves_nothing_after_the_next_start() {
    let rig = updated_by_an_older_release();
    let _core = rig.core();
    assert!(matches!(rig.state(), State::Updated { .. }));
    assert_eq!(entries(&rig.dir.0.join("Applications")), [APP_NAME]);
}

#[test]
fn a_shared_hidden_name_that_may_be_another_app_s_is_kept_at_the_start() {
    type Change = fn(&mut Rig);
    let cases: [(&str, Change); 4] = [
        ("no update", |rig| *lock(&rig.world.saved) = None),
        ("not started by the update", |rig| rig.after_update = false),
        ("the update did not go in", |rig| rig.running = v("1.0.0")),
        ("updated by a release with names of its own", |rig| {
            lock(&rig.world.saved).as_mut().unwrap().own_hidden_name = true;
        }),
    ];
    for (why, change) in cases {
        let mut rig = updated_by_an_older_release();
        change(&mut rig);
        for _ in 0..2 {
            let _core = rig.core();
            let old = rig.mac_app_path().with_file_name(SHARED_HIDDEN_NAME);
            assert_eq!(app_mark(&old).as_deref(), Some("older"), "{why}");
        }
    }
}

#[test]
fn the_start_and_the_update_of_one_app_keep_another_stranded_one() {
    let (mut rig, mut core) = mac_downloaded_with(FakeTools::release("1.1.0"), |rig| {
        for name in [".toolcrab-old-Toolcrab Beta", SHARED_HIDDEN_NAME] {
            write_app(&rig.mac_app_path().with_file_name(name), "beta");
        }
    });
    core.request(Request::Restart);
    assert!(matches!(rig.state(), State::Installing { .. }));
    drop(core);
    rig.running = v("1.1.0");
    rig.after_update = true;
    let _core = rig.core();
    assert!(matches!(rig.state(), State::Updated { .. }));
    assert_eq!(
        entries(&rig.dir.0.join("Applications")),
        [".toolcrab-old-Toolcrab Beta", SHARED_HIDDEN_NAME, APP_NAME]
    );
}

#[test]
fn a_repaired_app_s_hidden_one_goes_at_the_next_start() {
    let (mut rig, mut core) = mac_stranded();
    lock(&rig.world.rename_fails_to).clear();
    try_the_update_again(&mut core);
    drop(core);
    rig.running = v("1.1.0");
    let _core = rig.core();
    assert_eq!(entries(&rig.dir.0.join("Applications")), [APP_NAME]);
}

/// The download of v1.1.0 for a Mac whose tools answer as `tools`, cancelled while `program`
/// runs.
fn mac_cancelled_during(program: &'static str, tools: FakeTools) -> (Rig, Core) {
    let (rig, core) = mac_downloaded_with(tools, |rig| {
        let cancel = rig.cancel.clone();
        *lock(&rig.world.tools.during) = Some((
            program,
            Box::new(move || cancel.store(true, Ordering::SeqCst)),
        ));
    });
    assert!(rig.cancel.load(Ordering::SeqCst), "{program} did run");
    (rig, core)
}

#[track_caller]
fn assert_mac_cancelled(rig: &Rig, why: &str) {
    assert_eq!(rig.state(), available("1.1.0"), "{why}");
    assert_eq!(rig.status().error, None, "{why}");
    assert_eq!(app_mark(&rig.mac_app_path()).as_deref(), Some("old"));
    assert_eq!(entries(&rig.dir.0.join("Applications")), [APP_NAME]);
    assert!(entries(&rig.world.updates).is_empty(), "{why}");
}

#[test]
fn a_cancel_while_the_mac_app_is_unpacked_or_checked_offers_it_again() {
    let unpack = [bundle::DITTO, bundle::XATTR];
    let check = [
        bundle::PLUTIL,
        bundle::PLUTIL,
        bundle::CODESIGN,
        bundle::SPCTL,
    ];
    for (program, checks) in [
        (bundle::DITTO, &[][..]),
        (bundle::XATTR, &[]),
        (bundle::PLUTIL, &check),
        (bundle::SPCTL, &check),
    ] {
        let (rig, mut core) = mac_cancelled_during(program, FakeTools::release("1.1.0"));
        assert_mac_cancelled(&rig, program);
        assert_eq!(rig.world.tools.programs(), [&unpack, checks].concat());

        core.request(Request::Cancel);
        core.request(Request::Install);
        assert_eq!(rig.state(), ready("1.1.0"), "{program}");
        assert_eq!(rig.net.gets().len(), 2, "{program}: downloaded again");
    }
}

#[test]
fn a_cancel_before_the_mac_app_is_unpacked_runs_no_tool() {
    let rig = Rig::mac_app(FakeTools::release("1.1.0"));
    let core = rig.core();
    let zip = rig.dir.0.join("T.zip");
    let http = Stoppable::new(core.http.clone(), rig.cancel.clone());
    let stage = || {
        core.stage(
            &zip,
            &rig.mac_app_path(),
            "Toolcrab-1.1.0-macos-arm64.zip",
            &v("1.1.0"),
            &http,
        )
    };
    let folder = rig.dir.0.join("Applications");
    let staged = folder.join(mac_stage());
    assert_eq!(stage(), Ok(Some(staged.join(APP_NAME))));
    fs::remove_dir_all(&staged).unwrap();
    let ran = rig.world.tools.programs().len();

    rig.cancel.store(true, Ordering::SeqCst);
    assert_eq!(stage(), Ok(None));
    assert_eq!(rig.world.tools.programs().len(), ran);
    assert_eq!(entries(&folder), [APP_NAME]);
}

#[test]
fn a_mac_app_that_is_refused_after_a_cancel_is_no_failure() {
    for (program, tools) in [
        (
            bundle::DITTO,
            FakeTools {
                ditto_ok: false,
                ..FakeTools::release("1.1.0")
            },
        ),
        (
            bundle::CODESIGN,
            FakeTools {
                codesign_ok: false,
                ..FakeTools::release("1.1.0")
            },
        ),
    ] {
        let (rig, _core) = mac_cancelled_during(program, tools);
        assert_mac_cancelled(&rig, program);
    }
}

#[test]
fn a_cancel_after_the_mac_app_is_checked_is_too_late() {
    let (rig, mut core) = mac_downloaded(FakeTools::release("1.1.0"));
    rig.cancel.store(true, Ordering::SeqCst);
    core.request(Request::Cancel);
    assert_eq!(rig.state(), ready("1.1.0"));
    let staged = rig.dir.0.join("Applications").join(mac_stage());
    assert_eq!(app_mark(&staged.join(APP_NAME)).as_deref(), Some("new"));
    core.request(Request::Restart);
    assert_eq!(app_mark(&rig.mac_app_path()).as_deref(), Some("new"));
}

#[test]
fn the_last_request_made_while_the_mac_app_is_unpacked_wins() {
    use Request::{Cancel, Install};
    for (requests, installs) in [
        (&[Cancel][..], false),
        (&[Cancel, Install], true),
        (&[Cancel, Install, Cancel], false),
    ] {
        let rig = Rig::mac_app(FakeTools::release("1.1.0"));
        rig.serve("v1.1.0", b"zip bytes", None);
        let (gate, reached, free) = Gate::new();
        *lock(&rig.world.tools.during) = Some((
            bundle::DITTO,
            Box::new(move || {
                let _ = gate.hold();
            }),
        ));
        let mut core = rig.core();
        core.request(Request::CheckNow);
        let (worker, thread) = rig.run(core, Install);
        reached.recv_timeout(SOON).expect("ditto runs");
        for &request in requests {
            worker.request(request);
        }
        drop(free);
        let expected = if installs {
            ready("1.1.0")
        } else {
            available("1.1.0")
        };
        thread.join().unwrap();
        assert_eq!(rig.state(), expected, "{requests:?}");
        assert_eq!(lock(&rig.history).contains(&ready("1.1.0")), installs);
        assert_eq!(
            rig.net.gets().len(),
            1,
            "{requests:?}: an install takes the cancel back, nothing is downloaded twice"
        );
    }
}
