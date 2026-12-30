//! Running `brew`: where it is, which package names may be passed to it, the argv of each
//! action, and the [`Runner`] that starts it (the system, or a fake in tests). `brew` always
//! runs without a shell, with stdin closed and auto-update and analytics off.

use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

/// Where Homebrew installs `brew`, checked before `PATH` (a GUI session's `PATH` often lacks
/// it): Apple silicon, then Intel, then Linux (Homebrew on Linux).
pub const KNOWN_PLACES: [&str; 3] = [
    "/opt/homebrew/bin/brew",
    "/usr/local/bin/brew",
    "/home/linuxbrew/.linuxbrew/bin/brew",
];

/// Set for every `brew` run: no implicit `brew update`, no analytics, plain output.
pub const ENV: [(&str, &str); 4] = [
    ("HOMEBREW_NO_AUTO_UPDATE", "1"),
    ("HOMEBREW_NO_ANALYTICS", "1"),
    ("HOMEBREW_NO_COLOR", "1"),
    ("HOMEBREW_NO_ENV_HINTS", "1"),
];

/// A read (`outdated`, `info`) that takes longer is ended and reported as failed.
pub const READ_TIMEOUT: Duration = Duration::from_secs(60);
/// After a cancel's SIGTERM, how long the child may take before it is killed.
pub const CANCEL_GRACE: Duration = Duration::from_secs(3);
/// After the child ended, how long its output is still read (a grandchild may hold the pipe).
/// A read waits no longer for it either.
const DRAIN: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(50);

/// The first `brew` among [`KNOWN_PLACES`], then the directories of `path_var`, for which
/// `is_file` holds.
pub fn locate(is_file: impl Fn(&Path) -> bool, path_var: Option<&str>) -> Option<PathBuf> {
    let known = KNOWN_PLACES.iter().map(PathBuf::from);
    let on_path = path_var
        .unwrap_or_default()
        .split(':')
        .filter(|dir| !dir.is_empty())
        .map(|dir| Path::new(dir).join("brew"));
    known.chain(on_path).find(|path| is_file(path))
}

/// Whether `name` may be passed to `brew` as a package: `name`, `name@1.2` or
/// `user/tap/name`, made of ASCII letters, digits and `+ - _ . @`; never starting with `-`
/// or `.`, no empty or dot-only part, at most 200 characters.
pub fn valid_name(name: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "+-_.@".contains(c);
    let parts: Vec<&str> = name.split('/').collect();
    !name.is_empty()
        && name.len() <= 200
        && matches!(parts.len(), 1 | 3)
        && parts.iter().all(|part| {
            !part.is_empty()
                && !part.starts_with('-')
                && !part.starts_with('.')
                && part.chars().all(allowed)
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Formula,
    Cask,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Formula => "formula",
            Kind::Cask => "cask",
        }
    }
}

/// What an operation does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// One package, by its full name.
    Upgrade {
        name: String,
        kind: Kind,
    },
    UpgradeAll,
    /// `brew update`: fetches the newest package definitions.
    Update,
}

impl Action {
    /// The arguments after `brew`; each one argv item.
    pub fn argv(&self) -> Vec<String> {
        let words: Vec<&str> = match self {
            Action::Upgrade { name, kind } => {
                let flag = match kind {
                    Kind::Formula => "--formula",
                    Kind::Cask => "--cask",
                };
                vec!["upgrade", flag, name]
            }
            Action::UpgradeAll => vec!["upgrade"],
            Action::Update => vec!["update"],
        };
        words.into_iter().map(str::to_string).collect()
    }

    /// The same command for a Terminal window.
    pub fn terminal_command(&self) -> String {
        format!("brew {}", self.argv().join(" "))
    }
}

/// The file of the package index Homebrew reads from its API, under `brew --cache`; `brew update`
/// renews it.
pub const INDEX_FILE: &str = "api/formula.jws.json";

pub const OUTDATED_ARGS: [&str; 2] = ["outdated", "--json=v2"];
pub const INSTALLED_ARGS: [&str; 3] = ["info", "--json=v2", "--installed"];

/// How a `brew` ended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Exit {
    /// `None` when ended by a signal.
    pub code: Option<i32>,
    /// The number of that signal; always `None` on Windows.
    pub signal: Option<i32>,
}

impl From<ExitStatus> for Exit {
    fn from(status: ExitStatus) -> Self {
        #[cfg(unix)]
        let signal = std::os::unix::process::ExitStatusExt::signal(&status);
        #[cfg(not(unix))]
        let signal = None;
        Self {
            code: status.code(),
            signal,
        }
    }
}

/// A finished read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Output {
    /// `None` when ended by a signal (also after a timeout).
    pub code: Option<i32>,
    /// As [`Exit::signal`].
    pub signal: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

/// Starts `brew`.
pub trait Runner: Send + Sync {
    /// Where `brew` is now; `None` when Homebrew is not installed.
    fn locate(&self) -> Option<PathBuf>;
    /// Runs `brew args` to its end, at most `timeout`. On a timeout, or once `stop` is true, the
    /// child and every process it started are killed; a stopped read fails with
    /// `ErrorKind::Interrupted`, without waiting for its output.
    fn read(
        &self,
        brew: &Path,
        args: &[&str],
        timeout: Duration,
        stop: &AtomicBool,
    ) -> io::Result<Output>;
    /// When the package index ([`INDEX_FILE`]) was last renewed; `None` when that cannot be told
    /// (no such file: Homebrew without its API, or never updated).
    fn index_updated(&self, brew: &Path, stop: &AtomicBool) -> Option<SystemTime>;
    /// Runs `brew args`, handing each output line (stdout and stderr) to `line` as it comes.
    /// Once `cancel` is true the child gets SIGTERM, then SIGKILL after [`CANCEL_GRACE`].
    fn stream(
        &self,
        brew: &Path,
        args: &[String],
        cancel: &AtomicBool,
        line: &mut dyn FnMut(String),
    ) -> io::Result<Exit>;
}

/// The real `brew`.
pub struct SystemRunner;

/// Decision record: `docs/adr/0085-homebrew-processes.md`.
fn command(brew: &Path, args: &[impl AsRef<str>]) -> Command {
    let mut command = Command::new(brew);
    command
        .args(args.iter().map(AsRef::as_ref))
        .envs(ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

/// One output line: lossy UTF-8, without the line end, the text after the last `\r`.
fn clean(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim_end_matches(['\n', '\r']);
    text.rsplit('\r').next().unwrap_or_default().to_string()
}

/// The whole text of `pipe`, once it closes.
fn read_all(mut pipe: impl Read + Send + 'static) -> mpsc::Receiver<String> {
    let (sender, text) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        let _ = sender.send(String::from_utf8_lossy(&bytes).into_owned());
    });
    text
}

/// How long a stopped read's process group may take to end on SIGTERM before it gets SIGKILL:
/// enough for `brew update`'s `git` to remove its lock files, short enough not to hold up quitting.
#[cfg(unix)]
const TERM_GRACE: Duration = Duration::from_secs(1);

/// Ends `child` and, on Unix, its process group: the read's own (`process_group(0)`), so a
/// grandchild such as `brew update`'s `git fetch` does not live on holding the pipes. The group
/// gets SIGTERM, then SIGKILL for whatever is left after a grace time; returns as soon as it is
/// gone. Never reads the pipes.
///
/// Decision record: `docs/adr/0085-homebrew-processes.md`.
fn kill_group(child: &mut Child) {
    #[cfg(unix)]
    if let Ok(pid) = libc::pid_t::try_from(child.id()) {
        // SAFETY: plain signals to the group this read started. Its id is not given to another
        // process while the group has a member, the unreaped child included.
        let signal = |signal| unsafe { libc::kill(-pid, signal) };
        signal(libc::SIGTERM);
        let until = Instant::now() + TERM_GRACE;
        loop {
            let reaped = matches!(child.try_wait(), Ok(Some(_)));
            if reaped && signal(0) != 0 {
                break;
            }
            if Instant::now() >= until {
                signal(libc::SIGKILL);
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
    let _ = child.kill();
}

fn send_lines(pipe: impl Read + Send + 'static, sender: mpsc::Sender<String>) {
    thread::spawn(move || {
        let mut reader = BufReader::new(pipe);
        let mut bytes = Vec::new();
        while matches!(reader.read_until(b'\n', &mut bytes), Ok(n) if n > 0) {
            if sender.send(clean(&bytes)).is_err() {
                return;
            }
            bytes.clear();
        }
    });
}

impl Runner for SystemRunner {
    fn locate(&self) -> Option<PathBuf> {
        let path = std::env::var("PATH").ok();
        locate(|path| path.is_file(), path.as_deref())
    }

    /// Decision record: `docs/adr/0085-homebrew-processes.md`.
    fn read(
        &self,
        brew: &Path,
        args: &[&str],
        timeout: Duration,
        stop: &AtomicBool,
    ) -> io::Result<Output> {
        let mut command = command(brew, args);
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command.spawn()?;
        let stdout = read_all(child.stdout.take().expect("piped"));
        let stderr = read_all(child.stderr.take().expect("piped"));
        let deadline = Instant::now() + timeout;
        let mut timed_out = false;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if stop.load(Ordering::SeqCst) {
                kill_group(&mut child);
                let _ = child.wait();
                return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
            }
            if Instant::now() >= deadline {
                timed_out = true;
                kill_group(&mut child);
                break child.wait()?;
            }
            thread::sleep(POLL);
        };
        let Exit { code, signal } = status.into();
        Ok(Output {
            code,
            signal,
            stdout: stdout.recv_timeout(DRAIN).unwrap_or_default(),
            stderr: stderr.recv_timeout(DRAIN).unwrap_or_default(),
            timed_out,
        })
    }

    fn index_updated(&self, brew: &Path, stop: &AtomicBool) -> Option<SystemTime> {
        let output = self.read(brew, &["--cache"], READ_TIMEOUT, stop).ok()?;
        let cache = output.stdout.trim();
        if output.code != Some(0) || cache.is_empty() {
            return None;
        }
        std::fs::metadata(Path::new(cache).join(INDEX_FILE))
            .and_then(|meta| meta.modified())
            .ok()
    }

    /// Decision record: `docs/adr/0085-homebrew-processes.md`.
    fn stream(
        &self,
        brew: &Path,
        args: &[String],
        cancel: &AtomicBool,
        line: &mut dyn FnMut(String),
    ) -> io::Result<Exit> {
        let mut child = command(brew, args).spawn()?;
        let (sender, lines) = mpsc::channel();
        send_lines(child.stdout.take().expect("piped"), sender.clone());
        send_lines(child.stderr.take().expect("piped"), sender);
        let mut terminated_at: Option<Instant> = None;
        let mut ended: Option<(Instant, Exit)> = None;
        loop {
            match lines.recv_timeout(POLL) {
                Ok(text) => line(text),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    if ended.is_some() {
                        break;
                    }
                    thread::sleep(POLL);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if ended.is_none() {
                if let Some(status) = child.try_wait()? {
                    ended = Some((Instant::now(), status.into()));
                } else if cancel.load(Ordering::SeqCst) {
                    match terminated_at {
                        None => {
                            let _ = toolcrab_platform::stop_process(
                                toolcrab_platform::Pid(child.id()),
                                toolcrab_platform::StopMode::AskToClose,
                            );
                            terminated_at = Some(Instant::now());
                        }
                        Some(at) if at.elapsed() >= CANCEL_GRACE => {
                            let _ = child.kill();
                        }
                        Some(_) => {}
                    }
                }
            }
            if let Some((at, _)) = ended
                && at.elapsed() >= DRAIN
            {
                break;
            }
        }
        while let Ok(text) = lines.try_recv() {
            line(text);
        }
        Ok(ended.map(|(_, exit)| exit).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brew_is_found_in_the_known_places_first_then_on_the_path() {
        let only = |wanted: &'static str| move |path: &Path| path == Path::new(wanted);
        assert_eq!(
            locate(only("/opt/homebrew/bin/brew"), Some("/usr/bin")),
            Some("/opt/homebrew/bin/brew".into())
        );
        assert_eq!(
            locate(only("/usr/local/bin/brew"), None),
            Some("/usr/local/bin/brew".into()),
            "Intel"
        );
        assert_eq!(
            locate(|_| true, Some("/x/bin")),
            Some("/opt/homebrew/bin/brew".into()),
            "Apple silicon wins when both exist"
        );
        assert_eq!(
            locate(only("/home/linuxbrew/.linuxbrew/bin/brew"), None),
            Some("/home/linuxbrew/.linuxbrew/bin/brew".into()),
            "Homebrew on Linux, without it on the path"
        );
        assert_eq!(
            locate(
                only("/home/someone/.linuxbrew/bin/brew"),
                Some("/usr/bin::/home/someone/.linuxbrew/bin")
            ),
            Some("/home/someone/.linuxbrew/bin/brew".into()),
            "on the path, past an empty entry"
        );
        assert_eq!(locate(|_| false, Some("/usr/bin:/bin")), None);
        assert_eq!(locate(|_| false, None), None);
        assert_eq!(
            locate(only("brew"), Some("")),
            None,
            "an empty PATH is no directory"
        );
    }

    #[test]
    fn plain_versioned_and_tap_names_are_valid() {
        for name in [
            "wget",
            "a",
            "python@3.12",
            "openssl@3",
            "gtk+3",
            "lib_foo-bar.2",
            "some-user/some-tap/tool",
            "user/tap/tool@2",
            "Font-Name",
            &"x".repeat(200),
        ] {
            assert!(valid_name(name), "{name:?}");
        }
    }

    #[test]
    fn names_that_could_be_flags_paths_or_shell_are_refused() {
        for name in [
            "",
            "-v",
            "--force",
            "wget --force",
            " wget",
            "wget\n",
            ".hidden",
            "..",
            "user/tap",
            "user/tap/",
            "/abs/path/x",
            "a/b/c/d",
            "user/../tool",
            "user/tap/-x",
            "a;rm",
            "a&&b",
            "a|b",
            "$(x)",
            "`x`",
            "a>b",
            "a*",
            "a'b",
            "a\"b",
            "ä",
            &"x".repeat(201),
        ] {
            assert!(!valid_name(name), "{name:?}");
        }
    }

    #[test]
    fn each_action_has_its_argv_and_terminal_command() {
        let formula = Action::Upgrade {
            name: "some-user/some-tap/tool".into(),
            kind: Kind::Formula,
        };
        assert_eq!(
            formula.argv(),
            ["upgrade", "--formula", "some-user/some-tap/tool"]
        );
        let cask = Action::Upgrade {
            name: "viewer-app".into(),
            kind: Kind::Cask,
        };
        assert_eq!(cask.argv(), ["upgrade", "--cask", "viewer-app"]);
        assert_eq!(cask.terminal_command(), "brew upgrade --cask viewer-app");
        assert_eq!(Action::UpgradeAll.argv(), ["upgrade"]);
        assert_eq!(Action::Update.argv(), ["update"]);
        assert_eq!(Action::Update.terminal_command(), "brew update");
        assert_eq!(OUTDATED_ARGS, ["outdated", "--json=v2"]);
        assert_eq!(INSTALLED_ARGS, ["info", "--json=v2", "--installed"]);
    }

    #[test]
    fn every_run_turns_auto_update_and_analytics_off() {
        let command = command(Path::new("/bin/echo"), &["x"]);
        let envs: Vec<(String, String)> = command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.unwrap().to_string_lossy().into_owned(),
                )
            })
            .collect();
        for key in ["HOMEBREW_NO_AUTO_UPDATE", "HOMEBREW_NO_ANALYTICS"] {
            assert!(envs.contains(&(key.to_string(), "1".to_string())), "{key}");
        }
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["x"],
            "one argv item, no shell"
        );
    }

    #[test]
    fn output_lines_lose_their_ends_and_progress_redraws() {
        assert_eq!(clean(b"==> Pouring\n"), "==> Pouring");
        assert_eq!(clean(b"done\r\n"), "done");
        assert_eq!(clean(b"10%\r50%\r100%\n"), "100%");
        assert_eq!(clean(b"\n"), "");
        assert_eq!(clean(&[0x66, 0xff, b'\n']), "f\u{fffd}");
    }

    /// Runs `/bin/sh` (not brew) through the real runner: the streaming, the exit code, the
    /// timeout and the cancel, with processes this test starts itself.
    #[cfg(unix)]
    #[test]
    fn the_system_runner_streams_times_out_and_cancels_its_own_child() {
        let sh = Path::new("/bin/sh");
        let runner = SystemRunner;
        let never = AtomicBool::new(false);
        let output = runner
            .read(
                sh,
                &["-c", "echo out; echo err >&2; exit 3"],
                READ_TIMEOUT,
                &never,
            )
            .unwrap();
        assert_eq!(
            (output.code, output.stdout.as_str(), output.stderr.as_str()),
            (Some(3), "out\n", "err\n")
        );
        assert_eq!(output.signal, None);
        let killed = ["-c", "kill -KILL $$"];
        let output = runner.read(sh, &killed, READ_TIMEOUT, &never).unwrap();
        assert_eq!((output.code, output.signal), (None, Some(libc::SIGKILL)));
        assert!(!output.timed_out);
        let slow = runner
            .read(
                sh,
                &["-c", "exec sleep 5"],
                Duration::from_millis(200),
                &never,
            )
            .unwrap();
        assert!(slow.timed_out && slow.code.is_none());
        let stop = AtomicBool::new(true);
        let started = Instant::now();
        let stopped = runner.read(sh, &["-c", "exec sleep 30"], READ_TIMEOUT, &stop);
        assert_eq!(
            stopped.unwrap_err().kind(),
            io::ErrorKind::Interrupted,
            "a stopped read gives no output"
        );
        assert!(started.elapsed() < Duration::from_secs(1));
        let no_input = runner
            .read(sh, &["-c", "read x; echo got:$x"], READ_TIMEOUT, &never)
            .unwrap();
        assert_eq!(no_input.stdout, "got:\n", "stdin is closed, not waited on");

        let mut lines = Vec::new();
        let args = ["-c".to_string(), "echo a; echo b >&2; exit 0".to_string()];
        let exit = runner
            .stream(sh, &args, &never, &mut |line| lines.push(line))
            .unwrap();
        lines.sort();
        assert_eq!((exit.code, exit.signal), (Some(0), None));
        assert_eq!(lines, ["a", "b"]);

        let cancel = AtomicBool::new(true);
        let started = Instant::now();
        let args = ["-c".to_string(), "exec sleep 30".to_string()];
        let exit = runner.stream(sh, &args, &cancel, &mut |_| {}).unwrap();
        assert_eq!((exit.code, exit.signal), (None, Some(libc::SIGTERM)));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// A child that leaves a grandchild holding its pipes (as `brew update` leaves `git
    /// fetch`): a timeout or a stop ends both at once, and the read does not wait on the pipes.
    #[cfg(unix)]
    #[test]
    fn a_timeout_or_a_stop_ends_the_grandchildren_too() {
        let sh = Path::new("/bin/sh");
        let runner = SystemRunner;
        let gone = |pid: libc::pid_t| {
            let until = Instant::now() + Duration::from_secs(2);
            // SAFETY: signal 0 only asks whether the pid exists.
            while unsafe { libc::kill(pid, 0) } == 0 {
                if Instant::now() >= until {
                    return false;
                }
                thread::sleep(Duration::from_millis(10));
            }
            true
        };

        let never = AtomicBool::new(false);
        let started = Instant::now();
        let output = runner
            .read(
                sh,
                &["-c", "sleep 30 & echo $!; wait"],
                Duration::from_millis(300),
                &never,
            )
            .unwrap();
        assert!(output.timed_out && output.code.is_none());
        assert!(
            started.elapsed() < DRAIN,
            "the pipes closed with the group: {:?}",
            started.elapsed()
        );
        let grandchild: libc::pid_t = output.stdout.trim().parse().unwrap();
        assert!(gone(grandchild), "the grandchild {grandchild} was killed");

        let file = std::env::temp_dir().join(format!("toolcrab-brew-stop-{}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let stop = AtomicBool::new(false);
        let script = format!("sleep 30 & echo $! > '{}'; wait", file.display());
        let started = Instant::now();
        let stopped = thread::scope(|scope| {
            scope.spawn(|| {
                while std::fs::read_to_string(&file).map_or(true, |pid| !pid.ends_with('\n')) {
                    thread::sleep(Duration::from_millis(10));
                }
                stop.store(true, Ordering::SeqCst);
            });
            runner.read(sh, &["-c", &script], READ_TIMEOUT, &stop)
        });
        assert_eq!(stopped.unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert!(started.elapsed() < Duration::from_secs(5));
        let grandchild: libc::pid_t = std::fs::read_to_string(&file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let _ = std::fs::remove_file(&file);
        assert!(gone(grandchild), "the grandchild {grandchild} was killed");

        let dir = std::env::temp_dir().join(format!("toolcrab-brew-term-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("cleaned");
        let inner = dir.join("inner.sh");
        std::fs::write(
            &inner,
            "trap 'echo cleaned > \"$1\"; exit 0' TERM\nsleep 30 &\nwait\n",
        )
        .unwrap();
        let script = format!(
            "sh '{}' '{}' & echo $!; wait",
            inner.display(),
            marker.display()
        );
        let timeout = Duration::from_millis(300);
        let started = Instant::now();
        let output = runner.read(sh, &["-c", &script], timeout, &never).unwrap();
        let took = started.elapsed();
        assert!(output.timed_out);
        assert_eq!(
            std::fs::read_to_string(&marker).ok().as_deref(),
            Some("cleaned\n"),
            "the trap ran before any SIGKILL"
        );
        assert!(
            took < timeout + TERM_GRACE,
            "no wait once the group ended: {took:?}"
        );
        let grandchild: libc::pid_t = output.stdout.trim().parse().unwrap();
        assert!(gone(grandchild), "the grandchild {grandchild} ended");

        let started = Instant::now();
        let output = runner
            .read(
                sh,
                &["-c", "trap '' TERM; sleep 30 & echo $!; wait"],
                timeout,
                &never,
            )
            .unwrap();
        let took = started.elapsed();
        assert!(output.timed_out && output.code.is_none());
        assert!(
            took >= timeout + TERM_GRACE && took < timeout + TERM_GRACE + DRAIN,
            "killed after the grace: {took:?}"
        );
        let grandchild: libc::pid_t = output.stdout.trim().parse().unwrap();
        assert!(gone(grandchild), "the grandchild {grandchild} was killed");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
