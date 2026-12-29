//! Ends the running app and this program's other processes, and what an uninstall sees and changes
//! outside the config files.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::json;
use toolcrab_core::ErrorCode;
use toolcrab_ipc::{AlreadyRunning, Endpoint, NotRunning, Request, Response};
use toolcrab_platform::{APP_ID, EntryProgram, EntryRemoval, Pid, ProcessSample, StopMode};

use super::facts::{Running, Seen};
use super::plan::OsEntry;
use super::run::{Outcome, sentence};
use crate::agents::connect::Owner;
use crate::agents::{Os, RealSystem, System};
use crate::ui_commands::APP_QUIT;

/// How long the app may take to answer the request to quit.
pub const ANSWER_WAIT: Duration = Duration::from_secs(5);
/// How long the app may take to free its socket once it was asked.
pub const QUIT_WAIT: Duration = crate::ipc::AFTER_UPDATE_WAIT;
/// How long one look at the socket may take.
pub const PROBE_WAIT: Duration = Duration::from_secs(1);
/// How long the app's process may outlive its socket before it is ended like a helper.
pub const EXIT_WAIT: Duration = Duration::from_secs(5);
/// How long a process that was asked to end may take.
pub const ASKED_WAIT: Duration = Duration::from_secs(3);
/// How long a process that was ended by force may stay listed.
pub const FORCED_WAIT: Duration = Duration::from_secs(2);

/// The file name of the speech helper beside the program, without the extension.
const SPEECH_HELPER: &str = "toolcrab-tts";

/// The running app, the processes, the time and the entries in the OS, as an uninstall sees them.
pub trait Outside {
    /// Sends `request` to the app; the error is a [`NotRunning`] when none listens.
    fn send(&self, request: &Request, timeout: Duration) -> anyhow::Result<Response>;
    /// This user's processes; `None` when they cannot be listed.
    fn processes(&self) -> Option<Vec<ProcessSample>>;
    /// The arguments of the process `pid`, the program first; `None` when unreadable.
    fn args(&self, pid: Pid) -> Option<Vec<String>>;
    /// The AppImage file the process `pid` runs from; `None` outside one.
    fn appimage(&self, pid: Pid) -> Option<PathBuf>;
    fn stop(&self, pid: Pid, mode: StopMode) -> anyhow::Result<()>;
    fn now(&self) -> Instant;
    fn pause(&self, time: Duration);
    /// The path of this program that the entries in the OS are written with.
    fn program(&self) -> io::Result<PathBuf>;
    /// The program that `entry` starts; `None` when there is no entry.
    fn entry_program(&self, entry: OsEntry) -> anyhow::Result<Option<EntryProgram>>;
    /// Removes `entry` when it starts `program` or one that is gone.
    fn remove_entry(&self, entry: OsEntry, program: &Path) -> EntryRemoval;
}

/// This computer, with the app that listens on `endpoint`.
pub struct Here {
    pub endpoint: Endpoint,
}

impl Outside for Here {
    fn send(&self, request: &Request, timeout: Duration) -> anyhow::Result<Response> {
        toolcrab_ipc::send_within(&self.endpoint, request, timeout)
    }

    fn processes(&self) -> Option<Vec<ProcessSample>> {
        RealSystem.processes()
    }

    fn args(&self, pid: Pid) -> Option<Vec<String>> {
        RealSystem.process_args(pid)
    }

    fn appimage(&self, pid: Pid) -> Option<PathBuf> {
        toolcrab_platform::process_appimage(pid)
    }

    fn stop(&self, pid: Pid, mode: StopMode) -> anyhow::Result<()> {
        toolcrab_platform::stop_process(pid, mode)
    }

    fn now(&self) -> Instant {
        Instant::now()
    }

    fn pause(&self, time: Duration) {
        std::thread::sleep(time);
    }

    fn program(&self) -> io::Result<PathBuf> {
        toolcrab_platform::lasting_program()
    }

    fn entry_program(&self, entry: OsEntry) -> anyhow::Result<Option<EntryProgram>> {
        match entry {
            OsEntry::Login => toolcrab_platform::login_entry_program(),
            OsEntry::Menu => toolcrab_platform::menu_entry_program(APP_ID),
        }
    }

    fn remove_entry(&self, entry: OsEntry, program: &Path) -> EntryRemoval {
        match entry {
            OsEntry::Login => toolcrab_platform::remove_login_entry(program),
            OsEntry::Menu => toolcrab_platform::remove_menu_entry(APP_ID, program),
        }
    }
}

/// Whether an app listens, and whether the program `cli` has processes besides the app and this
/// one. Asks the app for nothing and changes nothing. Blocking.
pub fn look(os: Os, system: &dyn System, outside: &dyn Outside, cli: &Path) -> Running {
    let seen = |found| if found { Seen::Ours } else { Seen::Nothing };
    Running {
        app: seen(listens(outside)),
        helpers: processes(os, system, outside, cli).map_or(Seen::Unsure, |found| {
            seen(found.iter().any(|process| !may_be_app(outside, process)))
        }),
    }
}

/// Asks the running app to quit and waits until nobody listens. Blocking, up to [`ANSWER_WAIT`]
/// and [`QUIT_WAIT`].
///
/// Decision record: `docs/adr/0138-uninstall-quits-the-app-first.md`.
pub fn app(outside: &dyn Outside) -> Outcome {
    let refused = match outside.send(&Request::new(APP_QUIT, json!({})), ANSWER_WAIT) {
        Err(error) if error.is::<NotRunning>() => return Outcome::NothingThere,
        Ok(response) if !response.ok => refusal(response),
        Ok(_) | Err(_) => None,
    };
    if refused.is_none() && wait(outside, QUIT_WAIT, || !listens(outside)) {
        return Outcome::Removed(Vec::new());
    }
    let late = || {
        format!(
            "It was asked to quit, but it still answers after {} seconds.",
            QUIT_WAIT.as_secs()
        )
    };
    Outcome::Failed {
        why: Some(refused.unwrap_or_else(late)),
        by_hand: "Quit Toolcrab yourself, then run this again.".into(),
    }
}

/// Why the app will not quit, as sentences; `None` for one that is already quitting.
fn refusal(response: Response) -> Option<String> {
    let Some(error) = response.error else {
        return Some("It answered with an error but no message.".into());
    };
    let not_its_own = [
        ErrorCode::AgentNotAllowed,
        ErrorCode::AgentDenied,
        ErrorCode::Failed,
    ];
    if error.code == ErrorCode::Unavailable.as_str() {
        None
    } else if not_its_own.iter().any(|code| code.as_str() == error.code) {
        Some("It takes this request only from its own program, so it is another copy.".into())
    } else {
        Some(format!("It answered: {}", sentence(&error.message)))
    }
}

/// Whether an app listens, also one that is too busy to answer.
fn listens(outside: &dyn Outside) -> bool {
    let unanswerable = Request {
        version: 0,
        ..Request::new("", json!({}))
    };
    !matches!(outside.send(&unanswerable, PROBE_WAIT), Err(error) if error.is::<NotRunning>())
}

/// Ends the processes of the program `cli` that are left once the app is gone: asked first, then by
/// force. Blocking, up to [`EXIT_WAIT`], [`ASKED_WAIT`] and [`FORCED_WAIT`].
///
/// Decision record: `docs/adr/0138-uninstall-quits-the-app-first.md`.
pub fn helpers(os: Os, system: &dyn System, outside: &dyn Outside, cli: &Path) -> Outcome {
    let listed = || processes(os, system, outside, cli);
    wait(outside, EXIT_WAIT, || {
        listed().is_none_or(|found| !found.iter().any(|process| may_be_app(outside, process)))
    });
    let mut left = listed();
    if left.as_ref().is_some_and(Vec::is_empty) {
        return Outcome::NothingThere;
    }
    for (mode, limit) in [
        (StopMode::AskToClose, ASKED_WAIT),
        (StopMode::Force, FORCED_WAIT),
    ] {
        let mut reached = false;
        for process in left.iter().flatten() {
            match outside.stop(process.pid, mode) {
                Ok(()) => reached = true,
                Err(error) => log::debug!("process {} ({mode:?}): {error:#}", process.pid),
            }
        }
        if reached {
            wait(outside, limit, || {
                listed().is_some_and(|found| found.is_empty())
            });
        }
        left = listed();
    }
    let (why, them) = match left {
        Some(left) if left.is_empty() => return Outcome::Removed(Vec::new()),
        Some(left) => {
            let pids: Vec<String> = left.iter().map(|process| process.pid.to_string()).collect();
            let why = format!("Still running, by process id: {}.", pids.join(", "));
            (why, "these processes")
        }
        None => (
            "The running processes could not be listed.".into(),
            "every `toolcrab` process that is left",
        ),
    };
    Outcome::Failed {
        why: Some(why),
        by_hand: format!("End {them} yourself, then run this again."),
    }
}

/// This user's processes whose program file is `cli` or the speech helper beside it, or that run
/// from the AppImage `cli`; never this process. `None` when the processes cannot be listed.
fn processes(
    os: Os,
    system: &dyn System,
    outside: &dyn Outside,
    cli: &Path,
) -> Option<Vec<ProcessSample>> {
    let me = Pid(std::process::id());
    let in_appimage = outside.appimage(me).is_some();
    let ours = |process: &ProcessSample| {
        if in_appimage {
            return outside.appimage(process.pid).as_deref() == Some(cli);
        }
        process
            .path
            .as_deref()
            .is_some_and(|path| is_ours(os, system, path, cli))
    };
    let mut all = outside.processes()?;
    all.retain(|process| process.pid != me && ours(process));
    Some(all)
}

/// Whether the running program `path` is `cli` or the speech helper beside it, also after the file
/// was replaced.
fn is_ours(os: Os, system: &dyn System, path: &str, cli: &Path) -> bool {
    let path = match os {
        Os::Linux => path.strip_suffix(" (deleted)").unwrap_or(path),
        Os::Mac | Os::Windows => path,
    };
    let mut helper = cli.with_file_name(SPEECH_HELPER);
    if let Some(extension) = cli.extension() {
        helper.set_extension(extension);
    }
    let file = Path::new(path);
    [cli, helper.as_path()].into_iter().any(|program| {
        file == program || system.exists(file) && Owner::This(program).takes(os, system, Some(path))
    })
}

/// Whether `process` was started as the app is ([`crate::cli::app_start`]).
fn may_be_app(outside: &dyn Outside, process: &ProcessSample) -> bool {
    let args = outside.args(process.pid).unwrap_or_default();
    args.split_first()
        .is_some_and(|(_, words)| crate::cli::app_start(words).is_some())
}

/// Whether `done` came true within `limit`; it is asked at least once.
fn wait(outside: &dyn Outside, limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let look = || {
        if done() {
            Ok(())
        } else {
            Err(AlreadyRunning.into())
        }
    };
    let pause = |time| outside.pause(time);
    crate::ipc::start_when_free(look, || outside.now(), pause, limit).is_ok()
}
