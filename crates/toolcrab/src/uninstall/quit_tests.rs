use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;
use toolcrab_ipc::{NotRunning, Request, Response};
use toolcrab_platform::{
    EntryProgram, EntryRemoval, PermissionsReset, Pid, ProcessSample, StopMode, VolumesBack,
};
use toolcrab_update::install::Install;

use super::data::OwnData;
use super::facts::{Facts, Running, Seen};
use super::plan::{Expect, Item, OsEntry, Work, plan};
use super::plan_tests::written;
use super::quit::{
    ANSWER_WAIT, ASKED_WAIT, EXIT_WAIT, FORCED_WAIT, Outside, PROBE_WAIT, QUIT_WAIT, app, helpers,
    look, look_at_volumes,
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

    fn volumes_left(&self) -> bool {
        panic!("the volumes were looked at")
    }

    fn give_volumes_back(&self) -> anyhow::Result<VolumesBack> {
        unreachable!()
    }

    fn program(&self) -> io::Result<PathBuf> {
        panic!("the entries were looked at")
    }

    fn entry_program(&self, _: OsEntry) -> anyhow::Result<Option<EntryProgram>> {
        unreachable!()
    }

    fn menu_icon_there(&self) -> anyhow::Result<bool> {
        unreachable!()
    }

    fn watcher_parts(&self) -> Option<Vec<PathBuf>> {
        panic!("the watcher was looked at")
    }

    fn remove_entry(&self, _: OsEntry, _: &Path) -> EntryRemoval {
        unreachable!()
    }

    fn app_folders(&self) -> Vec<PathBuf> {
        unreachable!()
    }

    fn bundle_id(&self, _: &Path) -> Option<String> {
        unreachable!()
    }

    fn reset_permissions(&self) -> PermissionsReset {
        panic!("the permissions were reset")
    }

    fn names_in(&self, _: &Path) -> io::Result<Vec<OsString>> {
        unreachable!()
    }

    fn trash(&self, _: &Path) -> anyhow::Result<()> {
        unreachable!()
    }

    fn delete(&self, _: &Path) -> io::Result<()> {
        unreachable!()
    }

    fn install(&self) -> Install {
        unreachable!()
    }

    fn own_data(&self) -> anyhow::Result<OwnData> {
        Ok(OwnData::default())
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
    /// Volumes of other apps are left changed; an app that quits itself gives them back.
    changed: Cell<bool>,
    gives: fn() -> anyhow::Result<VolumesBack>,
    gave: Cell<usize>,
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
            changed: Cell::default(),
            gives: || panic!("volumes were given back"),
            gave: Cell::default(),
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
        if self.quits_after.is_some() {
            self.changed.set(false);
        }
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

    fn volumes_left(&self) -> bool {
        self.changed.get()
    }

    fn give_volumes_back(&self) -> anyhow::Result<VolumesBack> {
        self.gave.set(self.gave.get() + 1);
        (self.gives)()
    }

    fn program(&self) -> io::Result<PathBuf> {
        Ok(CLI.into())
    }

    fn entry_program(&self, _: OsEntry) -> anyhow::Result<Option<EntryProgram>> {
        Ok(None)
    }

    fn menu_icon_there(&self) -> anyhow::Result<bool> {
        Ok(false)
    }

    /// As in a build without a watcher.
    fn watcher_parts(&self) -> Option<Vec<PathBuf>> {
        None
    }

    fn remove_entry(&self, _: OsEntry, _: &Path) -> EntryRemoval {
        panic!("an entry was removed")
    }

    fn app_folders(&self) -> Vec<PathBuf> {
        unreachable!()
    }

    fn bundle_id(&self, _: &Path) -> Option<String> {
        unreachable!()
    }

    fn reset_permissions(&self) -> PermissionsReset {
        panic!("the permissions were reset")
    }

    fn names_in(&self, _: &Path) -> io::Result<Vec<OsString>> {
        unreachable!()
    }

    fn trash(&self, _: &Path) -> anyhow::Result<()> {
        unreachable!()
    }

    fn delete(&self, _: &Path) -> io::Result<()> {
        unreachable!()
    }

    /// The one kind that has no line of its own.
    fn install(&self) -> Install {
        Install::WindowsInstaller
    }

    fn own_data(&self) -> anyhow::Result<OwnData> {
        Ok(OwnData::default())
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
         Volumes of other apps: nothing to give back\n\
         Login entry: nothing there\n\
         Apps menu entry and icon: nothing there\n"
    );
    assert_eq!(
        told(&Fake::new(false, vec![this(CLI), processes[2].clone()])),
        "Dry run, nothing is changed.\n\
         Toolcrab: not running\n\
         Toolcrab's helper processes: would be ended\n\
         Volumes of other apps: nothing to give back\n\
         Login entry: nothing there\n\
         Apps menu entry and icon: nothing there\n"
    );
}

#[test]
fn the_quit_has_its_words_in_the_report() {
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

/// What the preview and then the run say of the other apps' volumes on `os`, and the exit code of
/// the run. Each has one line or, both, none.
fn volumes_told(os: Os, fake: &Fake) -> Option<(String, String, i32)> {
    let system = system();
    let mut real = Real {
        os,
        ..real(&system, fake)
    };
    let facts = Facts {
        running: look(os, &system, fake, Path::new(CLI)),
        volumes: look_at_volumes(os, fake),
        ..Facts::default()
    };
    let plan = plan(&facts, Scope::Everything);
    let (mut told, mut out, mut err) = (Vec::new(), Vec::new(), Vec::new());
    report::write_plan(&plan, &mut told);
    assert_eq!(fake.gave.get(), 0, "a preview changes nothing");
    let exit = reported(&plan, &mut real, &mut out, &mut err);
    let line = |bytes: Vec<u8>| {
        let text = String::from_utf8(bytes).unwrap();
        let mut lines = text.lines().filter_map(|line| {
            let line = line.strip_prefix("Volumes of other apps: ")?;
            Some(line.to_string())
        });
        let line = lines.next();
        assert_eq!(lines.next(), None);
        line
    };
    let (told, out, err) = (line(told), line(out), line(err));
    assert_eq!(told.is_some(), out.is_some());
    let quiet = ["given back", "nothing to give back"];
    let asks = out.clone().filter(|line| !quiet.contains(&line.as_str()));
    assert_eq!(err, asks);
    let failed = asks.is_some_and(|line| line.starts_with("not given"));
    assert!(!failed || exit != EXIT_OK);
    Some((told?, out?, exit))
}

/// An app without a socket that only a forced end stops, with volumes left changed.
fn hung(gives: fn() -> anyhow::Result<VolumesBack>) -> Fake {
    let app = Process {
        asked: None,
        ..process(2, CLI, &[])
    };
    Fake {
        changed: Cell::new(true),
        gives,
        ..Fake::new(false, vec![this(CLI), app])
    }
}

const WOULD: &str = "would be given back, and the apps named where that cannot be done";
const NOT_REACHED: &str = "given back, except for these apps, which could not be reached: a, b. If \
                           one of them sounds wrong the next time it plays, set its volume and \
                           output device yourself in the system's sound settings.";

#[test]
fn an_app_that_cannot_be_reached_is_a_line_to_read_and_needs_no_other_run() {
    let system = system();
    let fake = Fake {
        changed: Cell::new(true),
        gives: || Ok(VolumesBack::except(["b".into(), "a".into(), "b".into()])),
        ..Fake::new(false, vec![this(CLI)])
    };
    let met = real(&system, &fake).volumes();
    let [(Item::Volumes, outcome)] = &met[..] else {
        panic!("{met:?}");
    };
    let text = format!("Volumes of other apps: {NOT_REACHED}");
    assert_eq!(
        report::line(&Item::Volumes, outcome),
        (report::Need::Look, text)
    );
    assert!(!outcome.needs_another_run());
}

#[test]
fn after_a_forced_end_the_volumes_are_given_back_and_each_outcome_is_told() {
    type Case = (fn() -> anyhow::Result<VolumesBack>, &'static str, i32);
    let cases: [Case; 4] = [
        (|| Ok(VolumesBack::All), "given back", EXIT_OK),
        (
            || Ok(VolumesBack::NothingLeft),
            "nothing to give back",
            EXIT_OK,
        ),
        (
            || Ok(VolumesBack::except(["b".into(), "a".into(), "b".into()])),
            NOT_REACHED,
            EXIT_OK,
        ),
        (
            || Err(anyhow::anyhow!("no answer").context("the sound server")),
            "not given back. the sound server: no answer. Run this again, or look at your apps and \
             set their volume and output device yourself in the system's sound settings.",
            EXIT_COMMAND_ERROR,
        ),
    ];
    for (gives, text, exit) in cases {
        for os in [Os::Linux, Os::Windows] {
            let fake = hung(gives);
            let told = volumes_told(os, &fake);
            assert_eq!(told, Some((WOULD.into(), text.into(), exit)));
            assert_eq!(fake.gave.get(), 1);
            assert_eq!(fake.stopped().last(), Some(&(2, StopMode::Force)));
        }
    }
}

#[test]
fn volumes_are_given_back_only_where_some_are_left() {
    let quits = Fake {
        changed: Cell::new(true),
        ..Fake::app(Says::Yes, Some(Duration::ZERO))
    };
    let nothing = "nothing to give back".to_string();
    assert_eq!(
        volumes_told(Os::Linux, &quits),
        Some((WOULD.into(), nothing.clone(), EXIT_OK)),
        "the app gave them back as it quit"
    );
    let unchanged = Fake::new(false, vec![this(CLI)]);
    assert_eq!(
        volumes_told(Os::Windows, &unchanged),
        Some((nothing.clone(), nothing, EXIT_OK))
    );
    assert_eq!((quits.gave.get(), unchanged.gave.get()), (0, 0));

    let crashed_before = Fake {
        changed: Cell::new(true),
        gives: || Ok(VolumesBack::All),
        ..Fake::new(false, vec![this(CLI)])
    };
    assert_eq!(
        volumes_told(Os::Linux, &crashed_before),
        Some((WOULD.into(), "given back".into(), EXIT_OK)),
        "no forced end, but an earlier run left them"
    );
    assert_eq!(volumes_told(Os::Mac, &hung(|| panic!("on macOS"))), None);
}

#[test]
fn volumes_an_app_may_still_hold_are_not_given_back() {
    let still = "not given back. Toolcrab's own process may still be running and change them again. \
                 End it yourself, then run this again.";
    let mut stuck = hung(|| panic!("beside the app"));
    stuck.processes.get_mut()[1].forced = None;
    let mut unlisted = hung(|| panic!("beside an unknown process"));
    unlisted.listed = false;
    for fake in [stuck, unlisted] {
        assert_eq!(
            volumes_told(Os::Linux, &fake),
            Some((WOULD.into(), still.into(), EXIT_COMMAND_ERROR))
        );
    }
    let mut server = hung(|| Ok(VolumesBack::All));
    server.processes.get_mut()[1].args = vec![CLI, "mcp"];
    server.processes.get_mut()[1].forced = None;
    assert_eq!(
        volumes_told(Os::Linux, &server),
        Some((WOULD.into(), "given back".into(), EXIT_COMMAND_ERROR)),
        "a server that stays holds no volumes"
    );
    let stays = Fake {
        changed: Cell::new(true),
        ..Fake::app(Says::Yes, None)
    };
    assert_eq!(
        volumes_told(Os::Linux, &stays),
        Some((
            WOULD.into(),
            "not given back: Toolcrab is still running".into(),
            EXIT_COMMAND_ERROR
        ))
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
