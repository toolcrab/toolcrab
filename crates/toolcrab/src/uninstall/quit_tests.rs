use std::cell::{Cell, RefCell};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;
use toolcrab_ipc::{NotRunning, Request, Response};
use toolcrab_platform::{EntryProgram, EntryRemoval, Pid, ProcessSample, StopMode};

use super::facts::{Facts, Running, Seen};
use super::plan::{Expect, Item, OsEntry, Work, plan};
use super::quit::{
    ANSWER_WAIT, ASKED_WAIT, EXIT_WAIT, FORCED_WAIT, Outside, PROBE_WAIT, QUIT_WAIT, app, helpers,
    look,
};
use super::report;
use super::run::{Actions, Outcome};
use super::*;
use crate::agents::Os;
use crate::agents::tests::{FakeSystem, unix_home};
use crate::ui_commands::APP_QUIT;

const CLI: &str = "/apps/Toolcrab/toolcrab";
const HELPER: &str = "/apps/Toolcrab/toolcrab-tts";
const OTHER: &str = "/dev/target/toolcrab";
const POLL: Duration = Duration::from_millis(200);
const MS: Duration = Duration::from_millis(1);

/// An outside that no test may touch.
pub(super) struct Untouched;

impl Outside for Untouched {
    fn send(&self, _: &Request, _: Duration) -> anyhow::Result<Response> {
        panic!("the app was asked")
    }

    fn processes(&self) -> Option<Vec<ProcessSample>> {
        panic!("the processes were listed")
    }

    fn args(&self, _: Pid) -> Option<Vec<String>> {
        unreachable!()
    }

    fn appimage(&self, _: Pid) -> Option<PathBuf> {
        unreachable!()
    }

    fn stop(&self, _: Pid, _: StopMode) -> anyhow::Result<()> {
        unreachable!()
    }

    fn now(&self) -> Instant {
        unreachable!()
    }

    fn pause(&self, _: Duration) {
        unreachable!()
    }

    fn program(&self) -> io::Result<PathBuf> {
        panic!("the entries were looked at")
    }

    fn entry_program(&self, _: OsEntry) -> anyhow::Result<Option<EntryProgram>> {
        unreachable!()
    }

    fn remove_entry(&self, _: OsEntry, _: &Path) -> EntryRemoval {
        unreachable!()
    }
}

/// What the app says to `app.quit`.
#[derive(Clone, Copy)]
enum Says {
    Yes,
    Error(&'static str, &'static str),
    /// It takes the whole time and gives no answer.
    Nothing,
}

/// A process, and how long after a polite and a forced end it is gone; `None`: that end fails.
#[derive(Clone)]
struct Process {
    pid: u32,
    path: &'static str,
    args: Vec<&'static str>,
    appimage: Option<&'static str>,
    asked: Option<Duration>,
    forced: Option<Duration>,
    gone_at: Option<Duration>,
}

fn process(pid: u32, path: &'static str, args: &[&'static str]) -> Process {
    Process {
        pid,
        path,
        args: [&[path], args].concat(),
        appimage: None,
        asked: Some(Duration::ZERO),
        forced: Some(Duration::ZERO),
        gone_at: None,
    }
}

fn this(path: &'static str) -> Process {
    process(std::process::id(), path, &["uninstall"])
}

/// A computer whose clock only `pause` and an app without an answer move.
struct Fake {
    start: Instant,
    clock: Cell<Duration>,
    /// The app listens, until `quits_after` its request to quit.
    listening: bool,
    says: Says,
    quits_after: Option<Duration>,
    asked_at: Cell<Option<Duration>>,
    listed: bool,
    processes: RefCell<Vec<Process>>,
    stops: RefCell<Vec<(u32, StopMode)>>,
}

impl Fake {
    fn new(listening: bool, processes: Vec<Process>) -> Self {
        Fake {
            start: Instant::now(),
            clock: Cell::default(),
            listening,
            says: Says::Yes,
            quits_after: Some(Duration::ZERO),
            asked_at: Cell::default(),
            listed: true,
            processes: RefCell::new(processes),
            stops: RefCell::default(),
        }
    }

    fn app(says: Says, quits_after: Option<Duration>) -> Self {
        Fake {
            says,
            quits_after,
            ..Fake::new(true, vec![this(CLI)])
        }
    }

    fn there(&self) -> Vec<Process> {
        let now = self.clock.get();
        let mut all = self.processes.borrow().clone();
        all.retain(|process| process.gone_at.is_none_or(|at| now < at));
        all
    }

    fn find(&self, pid: Pid) -> Option<Process> {
        self.there().into_iter().find(|one| one.pid == pid.0)
    }

    fn stopped(&self) -> Vec<(u32, StopMode)> {
        self.stops.borrow().clone()
    }
}

impl Outside for Fake {
    fn send(&self, request: &Request, timeout: Duration) -> anyhow::Result<Response> {
        let gone = self
            .asked_at
            .get()
            .zip(self.quits_after)
            .is_some_and(|(asked, after)| self.clock.get() >= asked + after);
        if !self.listening || gone {
            return Err(NotRunning.into());
        }
        if request.command != APP_QUIT {
            assert_eq!((request.version, timeout), (0, PROBE_WAIT), "only a look");
            return Ok(Response::failure("version_mismatch", "no"));
        }
        assert_eq!(timeout, ANSWER_WAIT);
        self.asked_at.set(Some(self.clock.get()));
        match self.says {
            Says::Yes => Ok(Response::success(Value::Null)),
            Says::Error(code, message) => Ok(Response::failure(code, message)),
            Says::Nothing => {
                self.pause(timeout);
                anyhow::bail!("no answer from toolcrab")
            }
        }
    }

    fn processes(&self) -> Option<Vec<ProcessSample>> {
        let sample = |process: Process| ProcessSample {
            pid: Pid(process.pid),
            ppid: Pid(1),
            uid: 501,
            name: "toolcrab".into(),
            path: Some(process.path.into()),
            started_us: 1,
            cpu_ns: None,
            resident: 0,
        };
        self.listed
            .then(|| self.there().into_iter().map(sample).collect())
    }

    fn args(&self, pid: Pid) -> Option<Vec<String>> {
        let args = self.find(pid)?.args;
        Some(args.into_iter().map(Into::into).collect())
    }

    fn appimage(&self, pid: Pid) -> Option<PathBuf> {
        self.find(pid)?.appimage.map(Into::into)
    }

    fn stop(&self, pid: Pid, mode: StopMode) -> anyhow::Result<()> {
        self.stops.borrow_mut().push((pid.0, mode));
        let mut all = self.processes.borrow_mut();
        let process = all.iter_mut().find(|one| one.pid == pid.0).unwrap();
        let after = match mode {
            StopMode::AskToClose => process.asked,
            StopMode::Force => process.forced,
        };
        let Some(after) = after else {
            anyhow::bail!("refused");
        };
        let at = self.clock.get() + after;
        process.gone_at = Some(process.gone_at.map_or(at, |gone| gone.min(at)));
        Ok(())
    }

    fn now(&self) -> Instant {
        self.start + self.clock.get()
    }

    fn pause(&self, time: Duration) {
        self.clock.set(self.clock.get() + time);
    }

    fn program(&self) -> io::Result<PathBuf> {
        Ok(CLI.into())
    }

    fn entry_program(&self, _: OsEntry) -> anyhow::Result<Option<EntryProgram>> {
        Ok(None)
    }

    fn remove_entry(&self, _: OsEntry, _: &Path) -> EntryRemoval {
        panic!("an entry was removed")
    }
}

fn system() -> FakeSystem {
    unix_home().program(CLI).program(HELPER).program(OTHER)
}

fn real<'a>(system: &'a FakeSystem, outside: &'a Fake) -> Real<'a> {
    Real {
        os: Os::Linux,
        system,
        detections: &[],
        cli: Path::new(CLI),
        saved: Path::new("/data/saved.json"),
        outside,
    }
}

/// The outcome of [`helpers`] on Linux.
fn ended(outside: &Fake) -> Outcome {
    helpers(Os::Linux, &system(), outside, Path::new(CLI))
}

fn gone() -> Outcome {
    Outcome::Removed(Vec::new())
}

fn why(outcome: Outcome) -> String {
    match outcome {
        Outcome::Failed { why, .. } => why.unwrap(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_waits_are_long_enough_for_what_they_wait_for() {
    let secs = Duration::from_secs;
    assert_eq!((ANSWER_WAIT, PROBE_WAIT), (secs(5), secs(1)));
    assert_eq!((QUIT_WAIT, EXIT_WAIT), (secs(60), secs(5)));
    assert_eq!((ASKED_WAIT, FORCED_WAIT), (secs(3), secs(2)));
}

#[test]
fn only_the_whole_uninstall_quits_the_app_and_does_it_after_the_backups() {
    use Expect::{NothingThere, Remove, Unsure};
    let cases = [
        (Seen::Ours, Remove),
        (Seen::Nothing, NothingThere),
        (Seen::Unsure, Unsure),
    ];
    for (app, app_expected) in cases {
        for (helpers, helpers_expected) in cases {
            let facts = Facts {
                running: Running { app, helpers },
                ..Facts::default()
            };
            let works = |scope| {
                let steps = plan(&facts, scope).steps;
                steps.into_iter().map(|step| step.work).collect::<Vec<_>>()
            };
            assert_eq!(works(Scope::Integrations), [Work::Backups]);
            assert_eq!(works(Scope::Everything), [Work::Backups, Work::Quit]);
            assert_eq!(
                plan(&facts, Scope::Everything).steps[1].items,
                [(Item::App, app_expected), (Item::Helpers, helpers_expected)]
            );
        }
    }
}

#[test]
fn an_app_that_quits_in_time_is_gone() {
    for after in [Duration::ZERO, MS, Duration::from_secs(30), QUIT_WAIT] {
        let fake = Fake::app(Says::Yes, Some(after));
        assert_eq!(app(&fake), gone(), "{after:?}");
        let took = fake.clock.get();
        assert!(took >= after && took < after + POLL, "{after:?}: {took:?}");
    }
    let silent = Fake::app(Says::Nothing, Some(ANSWER_WAIT + MS));
    assert_eq!(app(&silent), gone(), "no answer, but it goes");
    let quitting = Says::Error("unavailable", "toolcrab is shutting down");
    let quitting = Fake::app(quitting, Some(Duration::from_secs(2)));
    assert_eq!(app(&quitting), gone(), "already on its way");
}

#[test]
fn an_app_that_stays_is_a_failure_after_the_wait_and_no_later() {
    for (says, waited) in [
        (Says::Yes, QUIT_WAIT),
        (Says::Nothing, ANSWER_WAIT + QUIT_WAIT),
    ] {
        for after in [None, Some(waited + MS)] {
            let fake = Fake::app(says, after);
            let why = why(app(&fake));
            assert!(why.contains("after 60 seconds"), "{why}");
            assert_eq!(fake.clock.get(), waited);
        }
    }
}

#[test]
fn no_app_is_not_running_and_a_refusal_is_told_at_once() {
    let fake = Fake::new(false, vec![]);
    assert_eq!(app(&fake), Outcome::NothingThere);
    assert_eq!(fake.clock.get(), Duration::ZERO);
    for (code, message, said) in [
        ("agent_not_allowed", "Refused: x.", "it is another copy."),
        ("agent_denied", "Refused: x.", "it is another copy."),
        ("failed", "Refused: x.", "it is another copy."),
        (
            "unknown_command",
            "unknown command `app.quit`",
            "It answered: unknown command `app.quit`.",
        ),
    ] {
        let fake = Fake::app(Says::Error(code, message), None);
        let why = why(app(&fake));
        assert!(why.ends_with(said), "{code}: {why}");
        assert_eq!(fake.clock.get(), Duration::ZERO, "{code}");
    }
}

#[test]
fn only_the_processes_of_this_program_are_ended_and_never_this_one() {
    let fake = Fake::new(
        false,
        vec![
            this(CLI),
            process(2, CLI, &["mcp", "--agent", "codex"]),
            process(3, HELPER, &["--stdio"]),
            process(4, "/apps/Toolcrab/toolcrab (deleted)", &["mcp"]),
            process(5, OTHER, &["mcp"]),
            process(6, "/dev/target/toolcrab-tts", &["--stdio"]),
            process(7, "/gone/toolcrab (deleted)", &["mcp"]),
            process(8, "/gone/toolcrab", &["mcp"]),
            process(9, "/apps/Toolcrab/toolcrab-other", &["mcp"]),
            process(10, "/usr/bin/vim", &[CLI]),
        ],
    );
    assert_eq!(ended(&fake), gone());
    let asked = [2, 3, 4].map(|pid| (pid, StopMode::AskToClose));
    assert_eq!(fake.stopped(), asked);
}

#[test]
fn a_program_file_matches_as_the_system_compares_names() {
    let cli = "C:/Apps/Toolcrab/toolcrab.exe";
    let paths = [
        "c:/apps/toolcrab/TOOLCRAB.EXE",
        "C:/Apps/Toolcrab/toolcrab-tts.exe",
        "C:/Dev/toolcrab.exe",
    ];
    let system = paths
        .iter()
        .fold(unix_home(), |all, path| all.program(path));
    let processes = |os| {
        let mut all = vec![this("C:/Apps/Toolcrab/toolcrab.exe")];
        all.extend(
            (2..)
                .zip(paths)
                .map(|(pid, path)| process(pid, path, &["mcp"])),
        );
        let fake = Fake::new(false, all);
        helpers(os, &system, &fake, Path::new(cli));
        fake.stopped()
            .iter()
            .map(|(pid, _)| *pid)
            .collect::<Vec<_>>()
    };
    assert_eq!(processes(Os::Windows), [2, 3]);
}

#[test]
fn in_an_appimage_the_processes_of_the_same_file_are_ended_and_its_own_mount_is_not() {
    const IMAGE: &str = "/home/me/Toolcrab.AppImage";
    let inside = |pid, path, image| Process {
        appimage: Some(image),
        ..process(pid, path, &["mcp"])
    };
    let mut me = this("/tmp/.mount_a/usr/bin/toolcrab");
    me.appimage = Some(IMAGE);
    let fake = Fake::new(
        false,
        vec![
            me,
            process(2, IMAGE, &["mcp"]),
            inside(3, "/tmp/.mount_b/usr/bin/toolcrab", IMAGE),
            inside(
                4,
                "/tmp/.mount_c/usr/bin/toolcrab",
                "/other/Toolcrab.AppImage",
            ),
        ],
    );
    let system = unix_home().program(IMAGE);
    let outcome = helpers(Os::Linux, &system, &fake, Path::new(IMAGE));
    assert_eq!(outcome, gone());
    assert_eq!(fake.stopped(), [(3, StopMode::AskToClose)]);
}

#[test]
fn a_process_is_asked_first_and_forced_only_when_it_stays() {
    use StopMode::{AskToClose, Force};
    let polite = (2, AskToClose);
    let forced = (2, Force);
    let late = ASKED_WAIT + MS;
    for (asked, force, stops, ends, waited) in [
        (
            Some(Duration::ZERO),
            None,
            vec![polite],
            true,
            Duration::ZERO,
        ),
        (Some(ASKED_WAIT), None, vec![polite], true, ASKED_WAIT),
        (
            Some(late),
            Some(Duration::ZERO),
            vec![polite, forced],
            true,
            ASKED_WAIT,
        ),
        (
            None,
            Some(Duration::ZERO),
            vec![polite, forced],
            true,
            Duration::ZERO,
        ),
        (
            None,
            Some(FORCED_WAIT),
            vec![polite, forced],
            true,
            FORCED_WAIT,
        ),
        (
            None,
            Some(FORCED_WAIT + MS),
            vec![polite, forced],
            false,
            FORCED_WAIT,
        ),
        (None, None, vec![polite, forced], false, Duration::ZERO),
    ] {
        let server = Process {
            asked,
            forced: force,
            ..process(2, CLI, &["mcp"])
        };
        let fake = Fake::new(false, vec![this(CLI), server]);
        let outcome = ended(&fake);
        let case = format!("{asked:?} {force:?}: {outcome:?}");
        assert_eq!(outcome == gone(), ends, "{case}");
        assert_eq!(fake.stopped(), stops, "{case}");
        assert_eq!(fake.clock.get(), waited, "{case}");
        if !ends {
            assert_eq!(why(outcome), "Still running, by process id: 2.");
        }
    }
}

#[test]
fn the_app_process_gets_time_to_exit_before_it_is_ended() {
    let exits = |after| Process {
        gone_at: Some(after),
        ..process(2, CLI, &["--background"])
    };
    let fake = Fake::new(false, vec![this(CLI), exits(EXIT_WAIT)]);
    assert_eq!(ended(&fake), Outcome::NothingThere);
    assert_eq!(fake.stopped(), []);

    let fake = Fake::new(false, vec![this(CLI), exits(EXIT_WAIT + MS)]);
    assert_eq!(ended(&fake), gone());
    assert_eq!(fake.stopped(), [(2, StopMode::AskToClose)]);
}

#[test]
fn processes_that_cannot_be_listed_are_a_failure() {
    let mut fake = Fake::new(false, vec![]);
    fake.listed = false;
    let text = why(ended(&fake));
    assert_eq!(text, "The running processes could not be listed.");
    let running = look(Os::Linux, &system(), &fake, Path::new(CLI));
    assert_eq!(running.helpers, Seen::Unsure);
}

#[test]
fn the_helpers_of_an_app_that_stays_are_left_alone() {
    let system = system();
    let server = || vec![this(CLI), process(2, CLI, &["mcp"])];
    let mut stays = Fake::new(true, server());
    stays.quits_after = None;
    let met = real(&system, &stays).quit();
    assert_eq!(met.len(), 1);
    assert_eq!(met[0].0, Item::App);
    assert_eq!(stays.stopped(), []);

    let quits = Fake::new(true, server());
    let both = [(Item::App, gone()), (Item::Helpers, gone())];
    assert_eq!(real(&system, &quits).quit(), both);

    let none = Fake::new(false, vec![this(CLI)]);
    let nothing = [Item::App, Item::Helpers].map(|item| (item, Outcome::NothingThere));
    assert_eq!(real(&system, &none).quit(), nothing);
}

#[test]
fn a_dry_run_tells_the_quit_and_asks_nothing() {
    let system = system();
    let told = |fake: &Fake| {
        let mut out = Vec::new();
        let exit = dry_run(Scope::Everything, &real(&system, fake), &mut out);
        assert_eq!(exit, EXIT_OK);
        assert_eq!((fake.asked_at.get(), fake.stopped()), (None, vec![]));
        String::from_utf8(out).unwrap()
    };
    let processes = [this(CLI), process(2, CLI, &[]), process(3, CLI, &["mcp"])];
    assert_eq!(
        told(&Fake::new(true, processes[..2].to_vec())),
        "Dry run, nothing is changed.\n\
         Toolcrab: would be asked to quit\n\
         Toolcrab's helper processes: none running\n\
         Login entry: nothing there\n\
         Apps menu entry and icon: nothing there\n"
    );
    assert_eq!(
        told(&Fake::new(false, vec![this(CLI), processes[2].clone()])),
        "Dry run, nothing is changed.\n\
         Toolcrab: not running\n\
         Toolcrab's helper processes: would be ended\n\
         Login entry: nothing there\n\
         Apps menu entry and icon: nothing there\n"
    );
}

#[test]
fn the_quit_has_its_words_in_the_report() {
    let written = |results: &[(Item, Outcome)]| {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let exit = report::write(results, &mut out, &mut err);
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (exit, text(out), text(err))
    };
    let system = system();
    let good = Fake::new(true, vec![this(CLI), process(2, CLI, &["mcp"])]);
    let out = "Toolcrab: quit\nToolcrab's helper processes: ended\n";
    assert_eq!(
        written(&real(&system, &good).quit()),
        (EXIT_OK, out.into(), String::new())
    );
    let stays = Fake::app(Says::Yes, None);
    let line = "Toolcrab: still running. It was asked to quit, but it still answers after 60 \
                seconds. Quit Toolcrab yourself, then run this again.\n";
    assert_eq!(
        written(&real(&system, &stays).quit()),
        (EXIT_COMMAND_ERROR, line.into(), line.into())
    );
    let stuck = Process {
        asked: None,
        forced: None,
        ..process(2, CLI, &["mcp"])
    };
    let stuck = Fake::new(false, vec![this(CLI), stuck]);
    let line = "Toolcrab's helper processes: failed: Still running, by process id: 2. End these \
                processes yourself, then run this again.\n";
    assert_eq!(
        written(&real(&system, &stuck).quit()),
        (
            EXIT_COMMAND_ERROR,
            format!("Toolcrab: not running\n{line}"),
            line.into()
        )
    );
}

#[cfg(unix)]
#[test]
fn a_real_server_is_asked_once_and_seen_to_go() {
    use std::sync::{Arc, Mutex, mpsc};
    use toolcrab_ipc::{Endpoint, Handler, Server};

    let dir = toolcrab_core::testing::TempDir::new("uninstall-quit");
    let endpoint = Endpoint::UnixPath(dir.join("t.sock"));
    let here = Here {
        endpoint: endpoint.clone(),
    };
    assert_eq!(app(&here), Outcome::NothingThere);

    let commands = Arc::new(Mutex::new(Vec::new()));
    let (quit, asked) = mpsc::channel();
    let heard = commands.clone();
    let handler: Handler = Arc::new(move |command, _| {
        heard.lock().unwrap().push(command.name);
        quit.send(()).unwrap();
        Ok(Value::Null)
    });
    let server = Server::start(&endpoint, handler).unwrap();
    let app_thread = std::thread::spawn(move || {
        asked.recv().unwrap();
        drop(server);
    });
    assert_eq!(app(&here), gone());
    app_thread.join().unwrap();
    assert_eq!(
        *commands.lock().unwrap(),
        [APP_QUIT],
        "a look is no command"
    );
}
