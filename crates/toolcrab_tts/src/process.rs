//! The engine that runs `toolcrab-tts` as a child process (the protocol is in the crate docs of the
//! helper).
//!
//! - **Load:** spawn the helper and wait for its [`Frame::Ready`]. EOF on stdout before it means
//!   the load failed (the message is why the stream ended, the exit status and the helper's last
//!   stderr line); no `Ready` within the load timeout kills it. A `Ready` later is a broken stream.
//! - **Privacy:** after `Ready` the helper's stderr is drained unread: the engine logs each
//!   unit's sizes there, which tell the length of the text. So a death after the load is
//!   reported with why the stream ended and the exit status alone, and a frame by its kind
//!   alone: its request id counts the units spoken.
//! - **Threads:** until `Ready` the helper's stderr goes to `log` at debug level. A blocked read
//!   never delays Stop during a request; only the end of a helper already seen dead is awaited for
//!   up to [`GRACE`] in one wait.
//! - **Stop:** the helper cannot abort a unit, so a set cancel flag makes [`Engine::speak`] give
//!   the unit up and return [`Error::Cancelled`] at once, the helper and its model kept. The next
//!   `speak` first reads and drops the rest of that unit, up to its [`Frame::End`], for at most the
//!   drain cap from when it starts waiting (and the unit timeout from that unit's last frame).
//! - **Death:** any break of the stream, a unit with no frame for the unit timeout (a hung helper),
//!   a panic in the audio callback and `Drop` kill and reap the helper. A drain that hits its cap,
//!   sees the stream break or a frame out of turn does the same and returns [`Error::GivenUpDied`]:
//!   the new unit was not sent, and a fresh load can speak it. A helper that died while idle is
//!   reaped by [`ProcessLoaded::is_alive`], and the next `speak` reports its end. After that the
//!   [`ProcessLoaded`] is dead for good: load again.

use std::io::{self, BufReader, Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::engine::{Engine, Error, LoadOptions, Result, Unit};
use crate::protocol::{Frame, request_line};

/// How long [`Engine::load`] waits for the model by default.
pub const LOAD_TIMEOUT: Duration = Duration::from_secs(60);
/// How long [`Engine::speak`] waits for the next frame of a unit by default. The helper sends a
/// unit's audio only once it is synthesized: at most [`crate::engine::MAX_DURATION_SECS`] (30 s) of
/// it, slower than real time on the CPU alone, so this leaves six times that.
pub const UNIT_TIMEOUT: Duration = Duration::from_secs(180);
/// How long [`Engine::speak`] waits for the rest of a unit given up on a cancel before it gives up
/// on the helper; a reader waits on it after Stop.
pub const DRAIN_CAP: Duration = Duration::from_secs(5);
/// How often [`Engine::speak`] looks at the cancel flag while it waits for a frame.
const POLL: Duration = Duration::from_millis(10);
/// How long a dying helper gets to exit on its own and finish its stderr before it is killed.
const GRACE: Duration = Duration::from_millis(300);
/// Longest stderr line kept, in bytes; ggml may log without newlines.
const MAX_LINE: usize = 4096;
/// `CREATE_NO_WINDOW`: a GUI-subsystem parent has no console to share, so one would flash.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The environment variable that names the helper program in place of the one beside the app.
pub(crate) const HELPER_ENV: &str = "TOOLCRAB_TTS_HELPER";
/// The helper's file name, without the system's suffix for programs.
const HELPER_NAME: &str = "toolcrab-tts";

/// The `toolcrab-tts` program this app runs, as an absolute path: the path in [`HELPER_ENV`] when
/// it is set and not empty, else the file beside the running program (with `.exe` on Windows); a
/// relative one is taken from the working folder. [`Error::HelperMissing`] with that path when no
/// file is there.
pub fn helper_path() -> Result<PathBuf> {
    let exe = std::env::current_exe().ok();
    find_helper(
        exe.as_deref().and_then(Path::parent),
        std::env::var_os(HELPER_ENV).as_deref(),
        std::env::consts::EXE_SUFFIX,
        |path: &Path| std::path::absolute(path),
        Path::is_file,
    )
}

/// [`helper_path`] over `exe_dir` (the running program's folder, if known), the value of
/// [`HELPER_ENV`], the program `suffix`, the step that makes a path absolute and the test that a
/// file is there.
///
/// Decision record: `docs/adr/0102-tts-helper-process.md`.
fn find_helper(
    exe_dir: Option<&Path>,
    env: Option<&std::ffi::OsStr>,
    suffix: &str,
    absolute: impl Fn(&Path) -> io::Result<PathBuf>,
    exists: impl Fn(&Path) -> bool,
) -> Result<PathBuf> {
    let path = match env.filter(|value| !value.is_empty()) {
        Some(value) => PathBuf::from(value),
        None => exe_dir
            .unwrap_or(Path::new(""))
            .join(format!("{HELPER_NAME}{suffix}")),
    };
    let path = absolute(&path).map_err(|_| Error::HelperMissing(path))?;
    if exists(&path) {
        Ok(path)
    } else {
        Err(Error::HelperMissing(path))
    }
}

/// Starts the helper program at a path and talks to it.
#[derive(Debug, Clone)]
pub struct ProcessEngine {
    helper: PathBuf,
    load_timeout: Duration,
    unit_timeout: Duration,
    drain_cap: Duration,
}

impl ProcessEngine {
    /// The engine over the `toolcrab-tts` binary at `helper`.
    pub fn new(helper: PathBuf) -> Self {
        Self {
            helper,
            load_timeout: LOAD_TIMEOUT,
            unit_timeout: UNIT_TIMEOUT,
            drain_cap: DRAIN_CAP,
        }
    }

    /// [`Engine::load`] gives up and kills the helper after `timeout` without its [`Frame::Ready`].
    pub fn with_load_timeout(mut self, timeout: Duration) -> Self {
        self.load_timeout = timeout;
        self
    }

    /// [`Engine::speak`] kills the helper and fails after `timeout` without a frame of its unit, or
    /// of the rest of a cancelled one.
    pub fn with_unit_timeout(mut self, timeout: Duration) -> Self {
        self.unit_timeout = timeout;
        self
    }

    /// [`Engine::speak`] kills the helper and fails with [`Error::GivenUpDied`] when the rest of a
    /// cancelled unit has not ended within `cap` of when it starts waiting for it.
    pub fn with_drain_cap(mut self, cap: Duration) -> Self {
        self.drain_cap = cap;
        self
    }
}

/// What a helper reader thread sends: a frame, or why the stream ended.
type Event = std::result::Result<Frame, String>;

struct Session {
    stdin: ChildStdin,
    frames: Receiver<Event>,
    next_id: u64,
    given_up: Option<GivenUp>,
}

/// A unit [`Engine::speak`] gave up on a cancel whose [`Frame::End`] is not read yet.
#[derive(Clone, Copy)]
struct GivenUp {
    id: u64,
    /// When its last frame came, for the unit timeout.
    heard: Instant,
}

/// The helper's stderr during the load.
#[derive(Default)]
struct Tail {
    state: Mutex<TailState>,
    done: Condvar,
}

#[derive(Default)]
struct TailState {
    last: String,
    /// Stderr reached EOF.
    done: bool,
    /// The load is over: lines are neither logged nor kept.
    quiet: bool,
}

impl Tail {
    fn line(&self, text: &[u8]) {
        let mut state = lock(&self.state);
        if state.quiet {
            return;
        }
        let text = String::from_utf8_lossy(text);
        let text = text.trim();
        if !text.is_empty() {
            log::debug!(target: "toolcrab_tts::helper", "{text}");
            state.last = text.to_owned();
        }
    }

    fn drain(&self, mut stderr: impl Read) {
        let mut buf = [0u8; 8192];
        let mut line = Vec::new();
        loop {
            match stderr.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    for &b in &buf[..n] {
                        if b == b'\n' {
                            self.line(&line);
                            line.clear();
                        } else if line.len() < MAX_LINE {
                            line.push(b);
                        }
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        self.line(&line);
        lock(&self.state).done = true;
        self.done.notify_all();
    }

    /// The load is over: forgets the kept line and drops every line from here on.
    fn quiet(&self) {
        let mut state = lock(&self.state);
        state.quiet = true;
        state.last.clear();
    }

    /// The last line of the load, after waiting up to `wait` for stderr to end.
    fn last(&self, wait: Duration) -> Option<String> {
        let state = lock(&self.state);
        let (state, _) = self
            .done
            .wait_timeout_while(state, wait, |state| !state.done)
            .unwrap_or_else(|e| e.into_inner());
        Some(state.last.clone()).filter(|l| !l.is_empty())
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn read_frames(stdout: impl Read, frames: Sender<Event>, dead: &AtomicBool) {
    let mut out = BufReader::new(stdout);
    let end = loop {
        match Frame::read(&mut out) {
            Ok(Some(frame)) => {
                if frames.send(Ok(frame)).is_err() {
                    return;
                }
            }
            Ok(None) => break "the helper closed its output".to_owned(),
            Err(e) => break format!("bad output from the helper: {e}"),
        }
    };
    dead.store(true, Ordering::SeqCst);
    let _ = frames.send(Err(end));
}

/// A running helper with its model loaded. Dropping it kills and reaps the process.
pub struct ProcessLoaded {
    child: Mutex<Child>,
    pid: u32,
    session: Mutex<Session>,
    /// The helper is gone or going.
    dead: Arc<AtomicBool>,
    /// The helper was stopped or its end was reported: [`Engine::speak`] answers
    /// [`Error::NotLoaded`].
    ended: AtomicBool,
    tail: Arc<Tail>,
}

impl std::fmt::Debug for ProcessLoaded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProcessLoaded")
            .field("pid", &self.pid)
            .field("dead", &self.dead.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

impl ProcessLoaded {
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// False once the helper is gone or going (its output ended, it exited or it was stopped). Each
    /// call reaps a helper that exited on its own, so the reap may come a call after the first false.
    pub fn is_alive(&self) -> bool {
        if let Ok(mut child) = self.child.try_lock()
            && let Ok(Some(_)) = child.try_wait()
        {
            self.dead.store(true, Ordering::SeqCst);
        }
        !self.dead.load(Ordering::SeqCst)
    }

    fn end(&self) {
        self.dead.store(true, Ordering::SeqCst);
        self.ended.store(true, Ordering::SeqCst);
    }

    fn stop(&self) {
        self.end();
        let mut child = lock(&self.child);
        let _ = child.kill();
        let _ = child.wait();
    }

    /// Reaps the helper (it gets [`GRACE`] to exit on its own, then is killed) and describes its
    /// end: `reason` and the exit status.
    fn die(&self, reason: &str) -> String {
        self.end();
        format!("{reason} ({})", self.reap())
    }

    fn reap(&self) -> String {
        let mut child = lock(&self.child);
        let deadline = Instant::now() + GRACE;
        while Instant::now() < deadline {
            match child.try_wait() {
                Ok(Some(status)) => return status.to_string(),
                Ok(None) => std::thread::sleep(POLL),
                Err(_) => break,
            }
        }
        let _ = child.kill();
        child
            .wait()
            .map_or_else(|e| e.to_string(), |status| status.to_string())
    }

    /// Decision record: `docs/adr/0102-tts-helper-process.md`.
    fn ready(&self, timeout: Duration) -> Result<()> {
        match lock(&self.session).frames.recv_timeout(timeout) {
            Ok(Ok(Frame::Ready)) => {
                self.tail.quiet();
                Ok(())
            }
            Ok(Ok(frame)) => {
                self.stop();
                Err(Error::LoadFailed(format!(
                    "a frame before Ready: {}",
                    kind(&frame)
                )))
            }
            Ok(Err(reason)) => Err(self.load_failed(&reason)),
            Err(RecvTimeoutError::Disconnected) => {
                Err(self.load_failed("the helper reader stopped"))
            }
            Err(RecvTimeoutError::Timeout) => {
                self.stop();
                Err(Error::LoadFailed(format!(
                    "not ready within {} s",
                    timeout.as_secs_f32()
                )))
            }
        }
    }

    /// The helper ended during the load: its end and its last stderr line.
    fn load_failed(&self, reason: &str) -> Error {
        let end = self.die(reason);
        Error::LoadFailed(match self.tail.last(GRACE) {
            Some(line) => format!("{end}: {line}"),
            None => end,
        })
    }

    /// Speaks `unit` under the unit timeout and the drain cap.
    ///
    /// Decision record: `docs/adr/0102-tts-helper-process.md`.
    fn speak(
        &self,
        unit: &Unit,
        on_start: &mut dyn FnMut(),
        on_audio: &mut dyn FnMut(&[i16]),
        cancel: &AtomicBool,
        (timeout, drain_cap): (Duration, Duration),
    ) -> Result<usize> {
        unit.check()?;
        if cancel.load(Ordering::SeqCst) {
            return Err(Error::Cancelled);
        }
        let mut session = lock(&self.session);
        if self.ended.load(Ordering::SeqCst) {
            return Err(Error::NotLoaded);
        }
        self.drain(&mut session, cancel, timeout, drain_cap)?;
        let wait = if self.is_alive() {
            Duration::ZERO
        } else {
            GRACE
        };
        match session.frames.recv_timeout(wait) {
            Err(RecvTimeoutError::Timeout) if wait.is_zero() => {}
            Err(RecvTimeoutError::Timeout) => {
                return Err(Error::HelperDied(self.die("the helper exited")));
            }
            Ok(Ok(frame)) => return Err(Error::HelperDied(self.out_of_turn(&frame))),
            Ok(Err(reason)) => return Err(Error::HelperDied(self.die(&reason))),
            Err(RecvTimeoutError::Disconnected) => {
                return Err(Error::HelperDied(self.die("the helper reader stopped")));
            }
        }
        let id = session.next_id;
        let line = request_line(id, unit)?;
        session.next_id += 1;
        if let Err(e) = session
            .stdin
            .write_all(&line)
            .and_then(|()| session.stdin.flush())
        {
            return Err(Error::HelperDied(
                self.die(&format!("cannot write to the helper: {e}")),
            ));
        }
        on_start();
        let mut total = 0;
        let mut heard = Instant::now();
        loop {
            let frame = match self.next_frame(&session.frames, cancel, heard, timeout, None) {
                Err(Error::Cancelled) => {
                    session.given_up = Some(GivenUp { id, heard });
                    return Err(Error::Cancelled);
                }
                frame => frame?,
            };
            heard = Instant::now();
            match frame {
                Frame::Start { id: of } if of == id => {}
                Frame::Audio { id: of, pcm } if of == id => {
                    if cancel.load(Ordering::SeqCst) {
                        session.given_up = Some(GivenUp { id, heard });
                        return Err(Error::Cancelled);
                    }
                    total += pcm.len();
                    if let Err(panic) = catch_unwind(AssertUnwindSafe(|| on_audio(&pcm))) {
                        self.stop();
                        resume_unwind(panic);
                    }
                }
                Frame::End { id: of, result } if of == id => {
                    return result.map(|()| total).map_err(Error::BadRequest);
                }
                frame => return Err(Error::HelperDied(self.out_of_turn(&frame))),
            }
        }
    }

    /// Reads and drops the rest of the unit given up last, up to its [`Frame::End`] (an error `End`
    /// too), for at most `cap` from now and `timeout` from its last frame. [`Error::Cancelled`]
    /// leaves the rest for the next call; any other failure ends the helper and is
    /// [`Error::GivenUpDied`].
    fn drain(
        &self,
        session: &mut Session,
        cancel: &AtomicBool,
        timeout: Duration,
        cap: Duration,
    ) -> Result<()> {
        let cap = Instant::now().checked_add(cap).map(|at| (at, cap));
        while let Some(GivenUp { id, heard }) = session.given_up {
            let frame = match self.next_frame(&session.frames, cancel, heard, timeout, cap) {
                Err(Error::HelperDied(why)) => return Err(Error::GivenUpDied(why)),
                frame => frame?,
            };
            match frame {
                Frame::Start { id: of } | Frame::Audio { id: of, .. } if of == id => {
                    session.given_up = Some(GivenUp {
                        id,
                        heard: Instant::now(),
                    });
                }
                Frame::End { id: of, .. } if of == id => session.given_up = None,
                frame => return Err(Error::GivenUpDied(self.out_of_turn(&frame))),
            }
        }
        Ok(())
    }

    /// The next frame from the helper, waited for in [`POLL`] steps: [`Error::Cancelled`] once
    /// `cancel` is set, the helper left as it is; no frame within `timeout` of `heard`, or by the
    /// instant of `cap` (with its length), kills the helper, and so does the end of the stream.
    fn next_frame(
        &self,
        frames: &Receiver<Event>,
        cancel: &AtomicBool,
        heard: Instant,
        timeout: Duration,
        cap: Option<(Instant, Duration)>,
    ) -> Result<Frame> {
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err(Error::Cancelled);
            }
            match frames.recv_timeout(POLL) {
                Err(RecvTimeoutError::Timeout)
                    if heard.elapsed() < timeout
                        && cap.is_none_or(|(at, _)| Instant::now() < at) => {}
                Err(RecvTimeoutError::Timeout) => {
                    let waited = match cap {
                        Some((at, cap)) if Instant::now() >= at => cap,
                        _ => timeout,
                    };
                    self.stop();
                    return Err(Error::HelperDied(format!(
                        "no sound from the helper within {} s; it was stopped",
                        waited.as_secs_f32()
                    )));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(Error::HelperDied(self.die("the helper reader stopped")));
                }
                Ok(Err(reason)) => return Err(Error::HelperDied(self.die(&reason))),
                Ok(Ok(frame)) => return Ok(frame),
            }
        }
    }

    /// Ends a helper that sent `frame` out of turn.
    fn out_of_turn(&self, frame: &Frame) -> String {
        log::debug!("tts helper: {} out of turn", kind(frame));
        self.die(&format!("a frame out of turn: {}", kind(frame)))
    }
}

impl Drop for ProcessLoaded {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A frame named without its payload, whose size would tell the length of the text, nor its id.
fn kind(frame: &Frame) -> &'static str {
    match frame {
        Frame::Ready => "Ready",
        Frame::Start { .. } => "Start",
        Frame::Audio { .. } => "Audio",
        Frame::End { .. } => "End",
    }
}

fn spawn_thread(name: &str, f: impl FnOnce() + Send + 'static) -> io::Result<()> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(f)
        .map(drop)
}

impl Engine for ProcessEngine {
    type Loaded = ProcessLoaded;

    fn load(&self, model: &Path, codec: &Path, options: &LoadOptions) -> Result<ProcessLoaded> {
        let mut command = Command::new(&self.helper);
        command.arg(model).arg(codec);
        if let Some(threads) = options.threads {
            command.arg(threads.to_string());
        }
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| match e.kind() {
                io::ErrorKind::NotFound => Error::HelperMissing(self.helper.clone()),
                kind => Error::Io {
                    kind,
                    reason: format!("cannot start {}: {e}", self.helper.display()),
                },
            })?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            unreachable!("all three pipes were requested");
        };
        let (frames_tx, frames) = mpsc::channel();
        let loaded = ProcessLoaded {
            pid: child.id(),
            child: Mutex::new(child),
            session: Mutex::new(Session {
                stdin,
                frames,
                next_id: 1,
                given_up: None,
            }),
            dead: Arc::new(AtomicBool::new(false)),
            ended: AtomicBool::new(false),
            tail: Arc::new(Tail::default()),
        };
        let tail = loaded.tail.clone();
        let dead = loaded.dead.clone();
        spawn_thread("tts-helper-stderr", move || tail.drain(stderr))
            .and_then(|()| {
                spawn_thread("tts-helper-stdout", move || {
                    read_frames(stdout, frames_tx, &dead);
                })
            })
            .map_err(|e| Error::Io {
                kind: e.kind(),
                reason: format!("cannot start a thread: {e}"),
            })?;
        loaded.ready(self.load_timeout)?;
        Ok(loaded)
    }

    fn speak(
        &self,
        model: &ProcessLoaded,
        unit: &Unit,
        on_audio: &mut dyn FnMut(&[i16]),
        cancel: &AtomicBool,
    ) -> Result<usize> {
        self.speak_with_start(model, unit, &mut || {}, on_audio, cancel)
    }

    fn speak_with_start(
        &self,
        model: &ProcessLoaded,
        unit: &Unit,
        on_start: &mut dyn FnMut(),
        on_audio: &mut dyn FnMut(&[i16]),
        cancel: &AtomicBool,
    ) -> Result<usize> {
        let times = (self.unit_timeout, self.drain_cap);
        model.speak(unit, on_start, on_audio, cancel, times)
    }

    fn is_alive(&self, model: &ProcessLoaded) -> bool {
        model.is_alive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    /// The working folder of `find`.
    const WORK: &str = "/work";

    /// `std::path::absolute` with `WORK` as the working folder.
    fn absolute(path: &Path) -> io::Result<PathBuf> {
        Ok(if path.has_root() {
            path.to_path_buf()
        } else {
            Path::new(WORK).join(path)
        })
    }

    /// `find_helper` where exactly the files in `present` exist.
    fn find(
        exe_dir: Option<&str>,
        env: Option<&str>,
        suffix: &str,
        present: &[&str],
    ) -> Result<PathBuf> {
        find_helper(
            exe_dir.map(Path::new),
            env.map(OsStr::new),
            suffix,
            absolute,
            |path| present.iter().any(|file| path == Path::new(file)),
        )
    }

    fn missing(path: &str) -> Result<PathBuf> {
        Err(Error::HelperMissing(path.into()))
    }

    #[test]
    fn the_override_wins_over_the_file_beside_the_app() {
        let both = ["/opt/tts", "/app/toolcrab-tts"];
        assert_eq!(
            find(Some("/app"), Some("/opt/tts"), "", &both),
            Ok("/opt/tts".into())
        );
        assert_eq!(
            find(Some("/app"), Some("/opt/tts"), "", &["/app/toolcrab-tts"]),
            missing("/opt/tts"),
            "a missing override is reported, not passed over"
        );
        assert_eq!(
            find(
                Some("/app"),
                Some("relative/tts"),
                ".exe",
                &["/work/relative/tts"]
            ),
            Ok("/work/relative/tts".into()),
            "from the working folder, no suffix added"
        );
    }

    #[test]
    fn a_relative_path_becomes_absolute_so_path_is_never_searched() {
        assert_eq!(
            find(
                Some("/app"),
                Some("toolcrab-tts"),
                "",
                &["/work/toolcrab-tts"]
            ),
            Ok("/work/toolcrab-tts".into()),
            "a bare name is a file in the working folder"
        );
        assert_eq!(
            find(Some("/app"), Some("toolcrab-tts"), "", &["toolcrab-tts"]),
            missing("/work/toolcrab-tts"),
            "never the bare name itself"
        );
        assert_eq!(
            find(Some(""), None, "", &["/work/toolcrab-tts"]),
            Ok("/work/toolcrab-tts".into()),
            "an empty folder of the app"
        );
        assert_eq!(
            find(Some("bin"), None, "", &["/work/bin/toolcrab-tts"]),
            Ok("/work/bin/toolcrab-tts".into())
        );
        let no_folder = find_helper(
            None,
            Some(OsStr::new("toolcrab-tts")),
            "",
            |_| Err(io::Error::other("no working folder")),
            |_| true,
        );
        assert_eq!(
            no_folder,
            missing("toolcrab-tts"),
            "missing when it cannot be made absolute"
        );
    }

    #[test]
    fn an_empty_or_unset_override_falls_back_to_the_file_beside_the_app() {
        for env in [None, Some("")] {
            assert_eq!(
                find(Some("/app"), env, "", &["/app/toolcrab-tts", ""]),
                Ok("/app/toolcrab-tts".into()),
                "{env:?}"
            );
        }
        assert_eq!(
            find(
                Some("/a b/MacOS"),
                Some(""),
                "",
                &["/a b/MacOS/toolcrab-tts"]
            ),
            Ok("/a b/MacOS/toolcrab-tts".into()),
            "a folder name with a space"
        );
    }

    #[test]
    fn no_file_beside_the_app_is_missing_with_the_path_looked_at() {
        assert_eq!(
            find(Some("/app"), None, "", &[]),
            missing("/app/toolcrab-tts")
        );
        assert_eq!(
            find(
                Some("/app"),
                None,
                "",
                &["/app/toolcrab-tts.exe", "/app/toolcrab"]
            ),
            missing("/app/toolcrab-tts"),
            "another file is not the helper"
        );
        assert_eq!(
            find(None, None, "", &["toolcrab-tts"]),
            missing("/work/toolcrab-tts"),
            "the app's folder unknown"
        );
    }

    #[test]
    fn windows_looks_for_the_exe() {
        assert_eq!(
            find(Some("/Apps"), None, ".exe", &["/Apps/toolcrab-tts.exe"]),
            Ok("/Apps/toolcrab-tts.exe".into())
        );
        assert_eq!(
            find(Some("/app"), None, ".exe", &["/app/toolcrab-tts"]),
            missing("/app/toolcrab-tts.exe"),
            "without the suffix it is not found"
        );
    }

    #[test]
    fn this_build_looks_beside_its_own_program() {
        let found = helper_path();
        let path = match &found {
            Ok(path) | Err(Error::HelperMissing(path)) => path.clone(),
            Err(other) => panic!("{other:?}"),
        };
        if std::env::var_os(HELPER_ENV).is_none_or(|value| value.is_empty()) {
            let exe = std::env::current_exe().unwrap();
            let want = format!("toolcrab-tts{}", std::env::consts::EXE_SUFFIX);
            assert_eq!(path.parent(), exe.parent());
            assert!(path.is_absolute(), "{}", path.display());
            assert_eq!(path.file_name(), Some(OsStr::new(&want)));
        }
        assert_eq!(found.is_ok(), path.is_file());
    }
}
