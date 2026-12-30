//! The OS-neutral parts of starting helper programs: launching without waiting or detached,
//! guarding a child for its whole life, and what revealing a path in the file manager means.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::AwakeGuard;

/// Starts `command` without waiting; an error only when it cannot start. Its end is waited for in
/// the background, so no zombie process stays, and a failure is logged with the program's file
/// name. Where no thread can start for that, a later start reaps it.
pub fn spawn_and_reap(mut command: Command) -> anyhow::Result<()> {
    let name = program_name(&command);
    let child = command.spawn()?;
    reap(Started { child, name }, |_| {});
    Ok(())
}

/// [`spawn_and_reap`]; `worked` runs on another thread once the program ended with success, or
/// still runs after `within`. It is dropped without a call after a failure, and where no thread
/// can start to watch the program.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn spawn_and_tell(
    mut command: Command,
    within: Duration,
    worked: impl FnOnce() + Send + 'static,
) -> anyhow::Result<()> {
    let name = program_name(&command);
    let child = command.spawn()?;
    reap(Started { child, name }, tell(within, worked));
    Ok(())
}

/// The watch of [`spawn_and_tell`], for [`reap_on`].
#[cfg(any(target_os = "linux", test))]
fn tell(
    within: Duration,
    worked: impl FnOnce() + Send + 'static,
) -> impl FnOnce(&mut Started) + Send + 'static {
    move |started| {
        if started.ends_well(within).is_ok() {
            worked();
        }
    }
}

/// A program this process started and has to reap.
struct Started {
    child: Child,
    name: String,
}

impl Started {
    /// Waits up to `within` for the end: true once it ended with success, false when it still
    /// runs then; an error, which names the program, after a failure.
    fn ends_well(&mut self, within: Duration) -> anyhow::Result<bool> {
        use anyhow::Context;

        let name = &self.name;
        let started = Instant::now();
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(true),
                Ok(Some(status)) => anyhow::bail!("`{name}` ended with {status}"),
                Ok(None) if started.elapsed() < within => std::thread::sleep(EXIT_POLL),
                Ok(None) => return Ok(false),
                Err(error) => {
                    return Err(error).with_context(|| format!("cannot wait for `{name}`"));
                }
            }
        }
    }

    /// Waits for the end and logs a failure.
    fn reap(mut self) {
        let ended = self.child.wait();
        self.log_end(ended);
    }

    /// Whether it still runs; one that ended is reaped, and its failure logged.
    fn still_runs(&mut self) -> bool {
        match self.child.try_wait() {
            Ok(None) => true,
            Ok(Some(status)) => {
                self.log_end(Ok(status));
                false
            }
            Err(error) => {
                self.log_end(Err(error));
                false
            }
        }
    }

    fn log_end(&self, ended: std::io::Result<ExitStatus>) {
        let name = &self.name;
        match ended {
            Ok(status) if status.success() => {}
            Ok(status) => log::warn!("`{name}` ended with {status}"),
            Err(error) => log::warn!("cannot wait for `{name}`: {:?}", error.kind()),
        }
    }
}

/// The programs no thread could start for.
type Left = Mutex<Vec<Started>>;

/// Runs `watch` on `started` and then reaps it, on a small thread.
fn reap(started: Started, watch: impl FnOnce(&mut Started) + Send + 'static) {
    static LEFT: Left = Mutex::new(Vec::new());
    let thread = std::thread::Builder::new().name(format!("toolcrab-{}", started.name));
    reap_on(|work| thread.spawn(work).map(drop), &LEFT, started, watch);
}

/// [`reap`] on the thread that `start` gives the work to, which then reaps what is `left` too.
/// When `start` fails, `watch` is dropped and `started` joins `left`, of which every program that
/// ended is reaped at once.
///
/// Decision record: `docs/adr/0134-known-limit-unwaited-program-stays-zombie.md`.
fn reap_on(
    start: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
    left: &'static Left,
    started: Started,
    watch: impl FnOnce(&mut Started) + Send + 'static,
) {
    let (give, given) = mpsc::channel::<Started>();
    let work = Box::new(move || {
        if let Ok(mut started) = given.recv() {
            watch(&mut started);
            started.reap();
        }
        while let Some(started) = take_one(left) {
            started.reap();
        }
    });
    match start(work) {
        Ok(()) => {
            let _ = give.send(started);
        }
        Err(error) => {
            log::warn!(
                "cannot start a thread to wait for `{}`: {:?}",
                started.name,
                error.kind()
            );
            let mut left = lock(left);
            left.push(started);
            left.retain_mut(Started::still_runs);
        }
    }
}

/// One of `left`, which is free again while the caller waits for it.
fn take_one(left: &Left) -> Option<Started> {
    lock(left).pop()
}

fn lock(left: &Left) -> MutexGuard<'_, Vec<Started>> {
    left.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts `command` so that it outlives this process: stdin, stdout and stderr are null, and the
/// child runs in a session of its own and keeps no other descriptor of this process (Unix) or in a
/// new process group without a console (Windows). It is reaped like [`spawn_and_reap`] while this
/// process runs.
pub fn spawn_detached(command: Command) -> anyhow::Result<()> {
    spawn_and_reap(detached(command))
}

/// Starts `command` like [`spawn_detached`] and waits up to `timeout` for its exit: an error when
/// it cannot start or exits with a failure, which names the program and its status. One that still
/// runs then counts as started: it goes on, and is reaped while this process runs.
pub fn spawn_detached_and_check(command: Command, timeout: Duration) -> anyhow::Result<()> {
    use anyhow::Context;

    let name = program_name(&command);
    let child = detached(command)
        .spawn()
        .with_context(|| format!("cannot start `{name}`"))?;
    let mut started = Started { child, name };
    if !started.ends_well(timeout)? {
        log::info!(
            "`{}` still runs after {timeout:?}; it counts as started",
            started.name
        );
        reap(started, |_| {});
    }
    Ok(())
}

/// How long opening a file waits for `open` or `xdg-open` to end. `open` tells in milliseconds that
/// no app opens the file; `xdg-open` is a slower script, and some of its back ends stay until the
/// opened app ends.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) const OPEN_WAIT: Duration = Duration::from_secs(2);

/// `command` with null stdio and apart from this process (see [`spawn_detached`]).
fn detached(mut command: Command) -> Command {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    detach(&mut command);
    command
}

#[cfg(unix)]
fn detach(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: `setsid`, `syscall`, `getrlimit` and `fcntl` are async-signal-safe and touch no
    // memory of the parent.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            close_inherited_on_exec();
            Ok(())
        });
    }
}

/// The highest descriptor the fallback marks when the limit is unknown or unlimited.
#[cfg(unix)]
const FD_SCAN_LIMIT: libc::rlim_t = 65_536;

/// Marks every descriptor from 3 up close-on-exec. Descriptors this process got without the
/// flag, such as an AppImage runtime's keep-alive pipe, would otherwise keep the old runtime
/// and its mount alive after an update restart. Std's own exec-error pipe has the flag already.
#[cfg(unix)]
unsafe fn close_inherited_on_exec() {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: close_range only changes this process's descriptor table.
        let marked = unsafe {
            libc::syscall(
                libc::SYS_close_range,
                3 as libc::c_uint,
                libc::c_uint::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            )
        };
        if marked == 0 {
            return;
        }
    }
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `limit` is a valid, writable rlimit.
    let highest = if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } == 0 {
        limit.rlim_cur.min(FD_SCAN_LIMIT)
    } else {
        FD_SCAN_LIMIT
    };
    for fd in 3..highest as libc::c_int {
        // SAFETY: on a descriptor that is not open this fails with EBADF and changes nothing.
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
}

#[cfg(target_os = "windows")]
fn detach(command: &mut Command) {
    use ::windows::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS};
    use std::os::windows::process::CommandExt;
    command.creation_flags((DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP).0);
}

/// How long the pipes may still be read once the child has exited: a process it left behind may
/// hold them open.
const READ_GRACE: Duration = Duration::from_millis(200);

/// How often a running child is checked for its exit.
const EXIT_POLL: Duration = Duration::from_millis(10);

/// Runs `command` (stdout and stderr piped, both read as they come) and gives its output once
/// the child exits, with what its pipes gave until shortly after; past `timeout` the child is
/// killed and reaped and this is an [`std::io::Error`] of the kind `TimedOut` (a timeout too long
/// for the clock: no limit). A start that fails keeps the system's error in the chain. A reader
/// of a pipe still held open by another process is left behind and drains it.
pub fn output_within(mut command: Command, timeout: Duration) -> anyhow::Result<Output> {
    use anyhow::Context;

    let name = program_name(&command);
    let deadline = Instant::now().checked_add(timeout);
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("cannot start `{name}`"))?;
    let readers = read_in_background(child.stdout.take(), &name)
        .and_then(|stdout| Ok((stdout, read_in_background(child.stderr.take(), &name)?)));
    let mut guard = ChildGuard::new(child);
    let Ok((stdout, stderr)) = readers else {
        guard.end();
        anyhow::bail!("cannot start the reader of `{name}`");
    };
    let status = loop {
        match guard.child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if deadline.is_none_or(|deadline| Instant::now() < deadline) => {
                std::thread::sleep(EXIT_POLL)
            }
            Ok(None) => {
                guard.end();
                let late = format!("`{name}` did not end within {timeout:?}");
                return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, late).into());
            }
            Err(error) => {
                guard.end();
                return Err(error).with_context(|| format!("cannot wait for `{name}`"));
            }
        }
    };
    let until = Instant::now() + READ_GRACE;
    Ok(Output {
        status,
        stdout: collect(&stdout, until),
        stderr: collect(&stderr, until),
    })
}

/// A thread that sends what `pipe` gives, chunk by chunk, until end of file; the channel closes
/// then (at once without a pipe). Once nobody receives, it reads on and drops the chunks: closing
/// the pipe would kill a process left behind with SIGPIPE at its next write.
fn read_in_background(
    pipe: Option<impl Read + Send + 'static>,
    name: &str,
) -> std::io::Result<Receiver<Vec<u8>>> {
    let (sender, chunks) = mpsc::channel();
    if let Some(mut pipe) = pipe {
        std::thread::Builder::new()
            .name(format!("toolcrab-{name}"))
            .spawn(move || {
                let mut buffer = [0; 8192];
                loop {
                    match pipe.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(read) => {
                            let _ = sender.send(buffer[..read].to_vec());
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
            })?;
    }
    Ok(chunks)
}

/// Every chunk sent until the channel closes or `until` passes.
fn collect(chunks: &Receiver<Vec<u8>>, until: Instant) -> Vec<u8> {
    let mut bytes = Vec::new();
    loop {
        match chunks.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(chunk) => bytes.extend(chunk),
            Err(RecvTimeoutError::Disconnected) => return bytes,
            Err(RecvTimeoutError::Timeout) => {
                bytes.extend(chunks.try_iter().flatten());
                return bytes;
            }
        }
    }
}

/// Makes `command` start without a console window: a GUI-subsystem parent has no console to
/// share, so one would flash.
#[cfg(target_os = "windows")]
pub fn no_console_window(command: &mut Command) -> &mut Command {
    use std::os::windows::process::CommandExt;
    command.creation_flags(::windows::Win32::System::Threading::CREATE_NO_WINDOW.0)
}

/// The file name of `command`'s program: `open` for `/usr/bin/open`.
fn program_name(command: &Command) -> String {
    let program = Path::new(command.get_program());
    program
        .file_name()
        .unwrap_or(program.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// A child process this app started, kept for as long as it runs; [`AwakeGuard::end`] kills exactly
/// this child and waits for it. An end by itself is logged once, by the first
/// [`AwakeGuard::has_ended`] that sees it.
pub struct ChildGuard {
    child: Child,
    ended: bool,
}

impl ChildGuard {
    pub fn new(child: Child) -> Self {
        Self {
            child,
            ended: false,
        }
    }

    /// How the child ended by itself: once, and never after [`AwakeGuard::end`].
    fn new_end(&mut self) -> Option<String> {
        if self.ended {
            return None;
        }
        let how = match self.child.try_wait() {
            Ok(None) => return None,
            Ok(Some(status)) => format!("its process ended with {status}"),
            Err(error) => format!("cannot wait for its process: {:?}", error.kind()),
        };
        self.ended = true;
        Some(how)
    }
}

impl AwakeGuard for ChildGuard {
    fn has_ended(&mut self) -> bool {
        if let Some(how) = self.new_end() {
            log::warn!("keep awake ended by itself: {how}");
        }
        self.ended
    }

    fn end(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.ended = true;
    }
}

/// What the file manager shows for a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevealTarget<'a> {
    /// The path, selected in its folder.
    Select(&'a Path),
    /// The folder of a path that does not exist (yet).
    OpenFolder(&'a Path),
}

/// `paths` by folder: each folder once, in the order first met, with its paths in order; a path
/// without a folder (a root) is left out.
pub fn files_by_folder(paths: &[PathBuf]) -> Vec<(&Path, Vec<&Path>)> {
    let mut groups: Vec<(&Path, Vec<&Path>)> = Vec::new();
    for path in paths {
        let Some(folder) = path.parent() else {
            continue;
        };
        match groups.iter_mut().find(|(known, _)| *known == folder) {
            Some((_, members)) => members.push(path),
            None => groups.push((folder, vec![path])),
        }
    }
    groups
}

/// What to show for `path`: the path itself when it exists, else its folder when that exists;
/// an error when neither does.
pub fn reveal_target(
    path: &Path,
    exists: impl Fn(&Path) -> bool,
) -> anyhow::Result<RevealTarget<'_>> {
    if exists(path) {
        Ok(RevealTarget::Select(path))
    } else if let Some(folder) = path.parent().filter(|folder| exists(folder)) {
        Ok(RevealTarget::OpenFolder(folder))
    } else {
        anyhow::bail!("{} does not exist yet", path.display())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_named_by_its_file_name() {
        assert_eq!(program_name(&Command::new("/usr/bin/open")), "open");
        assert_eq!(program_name(&Command::new("open")), "open");
        assert_eq!(program_name(&Command::new("bin/xdg-open")), "xdg-open");
        assert_eq!(program_name(&Command::new("explorer.exe")), "explorer.exe");
        assert_eq!(program_name(&Command::new("")), "");
    }

    #[test]
    fn a_program_that_cannot_start_is_an_error() {
        let missing = Command::new("/nonexistent/toolcrab-test-no-such-program");
        assert!(spawn_and_reap(missing).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_starts_is_reaped_in_the_background() {
        spawn_and_reap(Command::new("true")).unwrap();
        spawn_and_reap(Command::new("false")).unwrap();
    }

    /// A program that runs until its stdin, given too, is dropped.
    #[cfg(unix)]
    fn held() -> (Started, std::process::ChildStdin) {
        let mut child = Command::new("cat").stdin(Stdio::piped()).spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let name = "cat".into();
        (Started { child, name }, stdin)
    }

    #[cfg(unix)]
    fn no_thread(_: Box<dyn FnOnce() + Send>) -> std::io::Result<()> {
        Err(std::io::ErrorKind::WouldBlock.into())
    }

    /// Whether `pid` is no child of this process any more.
    #[cfg(unix)]
    fn reaped(pid: u32) -> bool {
        // SAFETY: a null status is allowed; WNOHANG never blocks.
        let answer =
            unsafe { libc::waitpid(pid as libc::pid_t, std::ptr::null_mut(), libc::WNOHANG) };
        answer == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD)
    }

    /// Waits for the end of the child `pid` and leaves it to be reaped.
    #[cfg(unix)]
    fn wait_for_end(pid: u32) {
        // SAFETY: an all-zero `siginfo_t` is valid.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: `info` is valid and writable; WNOWAIT leaves the child waitable.
        let answer = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        assert_eq!(answer, 0, "{}", std::io::Error::last_os_error());
    }

    #[cfg(unix)]
    #[test]
    fn a_program_no_thread_could_wait_for_is_reaped_by_the_thread_of_the_next_one() {
        static LEFT: Left = Mutex::new(Vec::new());
        let (first, first_stdin) = held();
        let (second, second_stdin) = held();
        let pids = [first.child.id(), second.child.id()];
        reap_on(no_thread, &LEFT, first, |_| {});
        reap_on(no_thread, &LEFT, second, |_| {});
        assert_eq!(lock(&LEFT).len(), 2, "both still run and are kept");

        let (third, third_stdin) = held();
        let third_pid = third.child.id();
        let mut thread = None;
        let start = |work: Box<dyn FnOnce() + Send>| {
            thread = Some(std::thread::spawn(work));
            Ok(())
        };
        reap_on(start, &LEFT, third, |_| {});
        drop((first_stdin, second_stdin, third_stdin));
        thread.unwrap().join().unwrap();
        assert!(lock(&LEFT).is_empty());
        assert!(reaped(third_pid));
        assert!(pids.into_iter().all(reaped));
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_ended_is_reaped_by_the_next_start_even_without_a_thread() {
        static LEFT: Left = Mutex::new(Vec::new());
        let (first, first_stdin) = held();
        let first_pid = first.child.id();
        reap_on(no_thread, &LEFT, first, |_| {});
        drop(first_stdin);
        wait_for_end(first_pid);

        let (second, second_stdin) = held();
        let second_pid = second.child.id();
        reap_on(no_thread, &LEFT, second, |_| {});
        assert!(reaped(first_pid));
        let kept: Vec<u32> = lock(&LEFT).iter().map(|left| left.child.id()).collect();
        assert_eq!(kept, [second_pid], "the one that still runs");

        drop(second_stdin);
        take_one(&LEFT).unwrap().reap();
    }

    #[cfg(unix)]
    #[test]
    fn only_a_program_that_works_is_told() {
        let limit = Duration::from_secs(30);
        let told = |program: &str| {
            let (send, told) = mpsc::channel();
            spawn_and_tell(Command::new(program), limit, move || {
                send.send(()).unwrap();
            })
            .unwrap();
            told.recv()
        };
        assert_eq!(told("true"), Ok(()));
        assert_eq!(told("false"), Err(mpsc::RecvError), "a failure");

        static LEFT: Left = Mutex::new(Vec::new());
        let (runs, stdin) = held();
        let (send, told) = mpsc::channel();
        let watch = tell(Duration::ZERO, move || send.send(()).unwrap());
        let mut thread = None;
        let start = |work: Box<dyn FnOnce() + Send>| {
            thread = Some(std::thread::spawn(work));
            Ok(())
        };
        reap_on(start, &LEFT, runs, watch);
        assert_eq!(told.recv(), Ok(()), "still runs after the limit");
        drop(stdin);
        thread.unwrap().join().unwrap();

        let (unwatched, stdin) = held();
        let (send, told) = mpsc::channel::<()>();
        let watch = tell(limit, move || send.send(()).unwrap());
        reap_on(no_thread, &LEFT, unwatched, watch);
        assert_eq!(told.recv(), Err(mpsc::RecvError), "nobody watched it");
        drop(stdin);
        take_one(&LEFT).unwrap().reap();
    }

    #[test]
    fn a_program_that_cannot_start_is_never_told() {
        let missing = Command::new("/nonexistent/toolcrab-test-no-such-program");
        let (send, told) = mpsc::channel::<()>();
        let limit = Duration::from_secs(30);
        assert!(spawn_and_tell(missing, limit, move || send.send(()).unwrap()).is_err());
        assert_eq!(told.recv(), Err(mpsc::RecvError));
    }

    #[cfg(unix)]
    #[test]
    fn a_detached_child_leads_its_own_session_with_null_stdio() {
        let out = std::env::temp_dir().join(format!(
            "toolcrab-detached-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_file(&out);
        let script = format!(
            "if read line; then i=read; else i=eof; fi; \
             echo \"$$ $(ps -o pgid= -p $$) $i\" > '{0}.tmp' && mv '{0}.tmp' '{0}'",
            out.display()
        );
        spawn_detached(shell(&script)).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !out.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "the child wrote nothing"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let text = std::fs::read_to_string(&out).unwrap();
        let _ = std::fs::remove_file(&out);
        let fields: Vec<&str> = text.split_whitespace().collect();
        assert_eq!(fields.len(), 3, "{text}");
        assert_eq!(fields[0], fields[1], "the child leads its group: {text}");
        // SAFETY: `getpgrp` cannot fail and reads no memory.
        let ours = unsafe { libc::getpgrp() };
        assert_ne!(fields[1], ours.to_string(), "not in this process group");
        assert_eq!(fields[2], "eof", "stdin is null");
    }

    /// Whether a child started by `start` sees descriptor `fd` open.
    #[cfg(unix)]
    fn child_sees(fd: i32, start: fn(Command) -> anyhow::Result<()>, tag: &str) -> String {
        let out = std::env::temp_dir().join(format!(
            "toolcrab-fd-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_file(&out);
        let script = format!(
            "if [ -e /dev/fd/{fd} ]; then s=open; else s=closed; fi; \
             echo $s > '{0}.tmp' && mv '{0}.tmp' '{0}'",
            out.display()
        );
        start(shell(&script)).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !out.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "the child wrote nothing"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let text = std::fs::read_to_string(&out).unwrap();
        let _ = std::fs::remove_file(&out);
        text.trim().to_string()
    }

    #[cfg(unix)]
    #[test]
    fn a_detached_child_keeps_no_descriptor_this_process_did_not_mark_close_on_exec() {
        use std::os::fd::AsRawFd;
        let file = std::fs::File::open("/dev/null").unwrap();
        // SAFETY: `dup` of an open descriptor; the copy has no close-on-exec flag.
        let inherited = unsafe { libc::dup(file.as_raw_fd()) };
        assert!(inherited > 2, "{inherited}");
        let seen = (
            child_sees(inherited, spawn_and_reap, "plain"),
            child_sees(inherited, spawn_detached, "detached"),
        );
        // SAFETY: `inherited` is ours and closed once.
        unsafe { libc::close(inherited) };
        assert_eq!(
            seen.0, "open",
            "a plain child inherits it, so the check sees it"
        );
        assert_eq!(seen.1, "closed", "a detached child does not");
    }

    #[test]
    fn a_detached_program_that_cannot_start_is_an_error() {
        let missing = Command::new("/nonexistent/toolcrab-test-no-such-program");
        assert!(spawn_detached(missing).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_checked_detached_program_gives_its_failure_and_a_slow_one_counts_as_started() {
        let limit = Duration::from_secs(10);
        spawn_detached_and_check(Command::new("true"), limit).unwrap();
        for (command, code) in [(Command::new("false"), 1), (shell("sleep 0.1; exit 4"), 4)] {
            let error = spawn_detached_and_check(command, limit).unwrap_err();
            let text = error.to_string();
            assert!(text.ends_with(&format!("exit status: {code}")), "{text}");
        }
        let started = Instant::now();
        let mut slow = Command::new("sleep");
        slow.arg("10");
        spawn_detached_and_check(slow, Duration::from_millis(100)).unwrap();
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(100), "{waited:?}");
        assert!(waited < Duration::from_secs(5), "{waited:?}");
    }

    #[test]
    fn a_checked_detached_program_that_is_missing_is_an_error_without_waiting() {
        let missing = Command::new("/nonexistent/toolcrab-test-no-such-program");
        let error = spawn_detached_and_check(missing, Duration::from_secs(30)).unwrap_err();
        assert!(error.to_string().contains("cannot start"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_running_child_is_not_ended_until_end_kills_it() {
        let mut guard = ChildGuard::new(Command::new("sleep").arg("30").spawn().unwrap());
        assert!(!guard.has_ended());
        assert!(!guard.has_ended(), "asking twice does not end it");
        assert_eq!(guard.new_end(), None, "it still runs");
        guard.end();
        assert_eq!(guard.new_end(), None, "an end that was asked for");
        assert!(guard.has_ended());
        guard.end();
        assert!(guard.has_ended(), "ending twice is harmless");
    }

    #[cfg(unix)]
    fn shell(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    #[cfg(unix)]
    #[test]
    fn a_quick_program_gives_its_output_and_status() {
        let limit = std::time::Duration::from_secs(5);
        let output = output_within(shell("echo out; echo err >&2; exit 3"), limit).unwrap();
        assert_eq!(output.stdout, b"out\n");
        assert_eq!(output.stderr, b"err\n");
        assert_eq!(output.status.code(), Some(3));
        let silent = output_within(Command::new("true"), limit).unwrap();
        assert!(silent.status.success() && silent.stdout.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_program_past_its_time_is_killed_and_an_error() {
        let started = std::time::Instant::now();
        let late = output_within(
            shell("echo early; exec sleep 30"),
            std::time::Duration::from_millis(200),
        );
        let late = late.unwrap_err();
        assert_eq!(format!("{late:#}"), "`sh` did not end within 200ms");
        assert_eq!(kind(&late), Some(std::io::ErrorKind::TimedOut));
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }

    /// The kind of the first OS error in the chain of `error`.
    fn kind(error: &anyhow::Error) -> Option<std::io::ErrorKind> {
        error.chain().find_map(crate::error_kind::error_kind)
    }

    #[cfg(unix)]
    #[test]
    fn a_background_process_holding_the_pipes_does_not_hold_the_result() {
        let started = std::time::Instant::now();
        let limit = std::time::Duration::from_secs(3);
        let output = output_within(shell("echo done; sleep 10 &"), limit).unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"done\n");
        assert!(started.elapsed() < limit);
    }

    #[cfg(unix)]
    #[test]
    fn a_process_left_behind_may_still_write_after_the_result() {
        let marker = std::env::temp_dir().join(format!(
            "toolcrab-left-behind-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_file(&marker);
        let script = format!(
            "(sleep 0.5; echo late; sleep 0.3; echo again && touch '{}') & echo early",
            marker.display()
        );
        let output = output_within(shell(&script), std::time::Duration::from_secs(5)).unwrap();
        assert_eq!(output.stdout, b"early\n");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !marker.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "the writer left behind died at its second write"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _ = std::fs::remove_file(&marker);
    }

    #[cfg(unix)]
    #[test]
    fn a_timeout_too_long_for_the_clock_is_no_limit() {
        let output = output_within(shell("echo hi"), Duration::MAX).unwrap();
        assert_eq!(output.stdout, b"hi\n");
    }

    #[cfg(unix)]
    #[test]
    fn stderr_beyond_a_pipe_buffer_is_read_while_stdout_is_open() {
        let script = "head -c 200000 /dev/zero >&2; echo out";
        let limit = std::time::Duration::from_secs(5);
        let output = output_within(shell(script), limit).unwrap();
        assert_eq!(output.stderr.len(), 200_000);
        assert_eq!(output.stdout, b"out\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_child_that_closes_its_output_and_runs_on_is_killed_at_the_limit() {
        let started = std::time::Instant::now();
        let late = output_within(
            shell("exec >&- 2>&-; exec sleep 30"),
            std::time::Duration::from_millis(300),
        );
        assert!(late.unwrap_err().to_string().contains("did not end"));
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }

    #[test]
    fn a_missing_program_is_an_error_without_waiting() {
        let missing = Command::new("/nonexistent/toolcrab-test-no-such-program");
        let error = output_within(missing, std::time::Duration::from_secs(30)).unwrap_err();
        assert!(error.to_string().contains("cannot start"), "{error}");
        assert_eq!(kind(&error), Some(std::io::ErrorKind::NotFound));
    }

    #[cfg(unix)]
    #[test]
    fn a_child_that_exited_by_itself_has_ended() {
        let mut guard = ChildGuard::new(Command::new("true").spawn().unwrap());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !guard.has_ended() {
            assert!(std::time::Instant::now() < deadline, "`true` did not exit");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        guard.end();
        assert!(guard.has_ended());
    }

    #[cfg(unix)]
    #[test]
    fn an_end_by_itself_gives_its_status_once() {
        for (script, how) in [
            ("exit 0", "its process ended with exit status: 0"),
            ("exit 3", "its process ended with exit status: 3"),
            ("kill -9 $$", "its process ended with signal: 9 (SIGKILL)"),
        ] {
            let mut guard = ChildGuard::new(shell(script).spawn().unwrap());
            let deadline = Instant::now() + Duration::from_secs(5);
            let told = loop {
                if let Some(told) = guard.new_end() {
                    break told;
                }
                assert!(Instant::now() < deadline, "`{script}` did not exit");
                std::thread::sleep(Duration::from_millis(10));
            };
            assert_eq!(told, how);
            assert_eq!(guard.new_end(), None, "{script}: told once");
            assert!(guard.has_ended(), "{script}");
            guard.end();
            assert_eq!(guard.new_end(), None, "{script}: nor after an end");
        }
    }

    fn only(existing: &[&str]) -> impl Fn(&Path) -> bool {
        move |path| existing.iter().any(|known| Path::new(known) == path)
    }

    #[test]
    fn files_are_grouped_by_folder_in_the_order_first_met() {
        let paths = |list: &[&str]| list.iter().map(PathBuf::from).collect::<Vec<_>>();
        let p = Path::new;
        assert!(files_by_folder(&[]).is_empty(), "nothing");
        let one = paths(&["/a/x"]);
        assert_eq!(files_by_folder(&one), [(p("/a"), vec![p("/a/x")])]);
        let mixed = paths(&["/b/x", "/a/y", "/b/z", "/a/b/c", "/b/x"]);
        assert_eq!(
            files_by_folder(&mixed),
            [
                (p("/b"), vec![p("/b/x"), p("/b/z"), p("/b/x")]),
                (p("/a"), vec![p("/a/y")]),
                (p("/a/b"), vec![p("/a/b/c")]),
            ],
            "a nested folder is its own group; a repeat stays"
        );
        let roots = paths(&["/", "/x"]);
        assert_eq!(
            files_by_folder(&roots),
            [(p("/"), vec![p("/x")])],
            "a root has no folder"
        );
    }

    #[test]
    fn an_existing_path_is_selected() {
        let path = Path::new("/notes/today.txt");
        let target = reveal_target(path, only(&["/notes/today.txt", "/notes"])).unwrap();
        assert_eq!(target, RevealTarget::Select(path));
    }

    #[test]
    fn a_missing_path_opens_its_existing_folder() {
        let target = reveal_target(Path::new("/notes/later.txt"), only(&["/notes"])).unwrap();
        assert_eq!(target, RevealTarget::OpenFolder(Path::new("/notes")));
    }

    #[test]
    fn a_path_whose_folder_is_missing_too_is_an_error() {
        let error = reveal_target(Path::new("/gone/later.txt"), only(&["/"])).unwrap_err();
        assert_eq!(error.to_string(), "/gone/later.txt does not exist yet");
    }

    #[test]
    fn a_path_without_a_folder_is_an_error_unless_it_exists() {
        let error = reveal_target(Path::new("/"), only(&[])).unwrap_err();
        assert_eq!(error.to_string(), "/ does not exist yet");
        assert_eq!(
            reveal_target(Path::new("/"), only(&["/"])).unwrap(),
            RevealTarget::Select(Path::new("/"))
        );
        let error = reveal_target(Path::new(""), only(&[])).unwrap_err();
        assert_eq!(error.to_string(), " does not exist yet");
    }
}
