use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use toolcrab_core::fault;
use toolcrab_core::testing::{TempDir, capture_logs, logged_here};
use toolcrab_platform::removal_watch::trigger::WatcherPlaces;
use toolcrab_platform::removal_watch::{
    Answer, Facts, GONE_AFTER, Lookup, Presence, Step, Volume, Watching,
};
use toolcrab_platform::{AppDirs, EntryProgram, EntryRemoval, Pid, ProcessSample};

use super::*;
use crate::agents::config_file::{FileError, backup_path, desktop_entry};
use crate::agents::connect::Status;
use crate::agents::detect::{Detection, Found, Source};
use crate::agents::tests::{FakeSystem, unix_home};
use crate::agents::{AGENTS, Ran, ReplaceError, System};
use crate::uninstall::entry_tests::Computer;

/// The only way to a permit: a removal that lasts, the question, and a click on **Remove**.
fn permit() -> Permit {
    let gone = Facts {
        program: Presence::Missing,
        same_file: Lookup::Nothing,
        app_at_known_place: Lookup::Nothing,
        stranded: Lookup::Nothing,
        volume: Volume::Mounted,
    };
    let start = Instant::now();
    let Step::LookAgainIn(_, watching) = Watching::begin().look(&gone, start) else {
        panic!("it asked at once")
    };
    let Step::Ask(_, question) = watching.look(&gone, start + GONE_AFTER) else {
        panic!("it did not ask")
    };
    match question.answered(Answer::Remove, &gone) {
        Step::CleanUp(permit) => permit,
        other => panic!("{other:?}"),
    }
}

/// A home folder on the disk, and what every run of Codex' program gives; `None`: it is not there. A
/// look, a read or a write outside the folder panics, and so does the start of another program.
struct Home(TempDir, Option<Ran>);

const CODEX: &str = "/opt/bin/codex";
/// Codex' settings for every user of the computer, which this computer does not have.
const CODEX_FOR_ALL: &str = "/etc/codex";

impl Home {
    fn new(name: &str) -> Self {
        Home(TempDir::new(name), None)
    }

    fn with_codex(name: &str, ran: Ran) -> Self {
        Home(TempDir::new(name), Some(ran))
    }

    fn inside<'a>(&self, path: &'a Path) -> &'a Path {
        assert!(path.starts_with(self.0.path()), "outside: {path:?}");
        path
    }

    fn at(&self, path: &str) -> PathBuf {
        self.0.path().join(path)
    }

    fn write(&self, path: &Path, text: &str) {
        std::fs::create_dir_all(self.inside(path).parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn config(&self, id: AgentId) -> PathBuf {
        id.agent().config_file(Os::CURRENT, self).unwrap()
    }

    fn settings(&self) -> PathBuf {
        status_bridge::settings_file(Os::CURRENT, self).unwrap()
    }

    fn saved(&self) -> PathBuf {
        self.at("data").join(status_bridge::SAVED_FILE)
    }

    /// The removed program.
    fn gone(&self) -> PathBuf {
        self.at("Applications/Toolcrab.app/Contents/MacOS/toolcrab")
    }

    /// The program of the watcher.
    fn kept_copy(&self) -> PathBuf {
        self.at("data/removal/0.5.0/toolcrab")
    }

    /// Connects every agent to `program`.
    fn connect(&self, program: &Path) {
        let cli = program.to_str().unwrap();
        let servers = format!("{{\"mcpServers\": {{\"toolcrab\": {{\"command\": \"{cli}\"}}}}}}");
        for (id, text) in [
            (AgentId::ClaudeCode, servers),
            (AgentId::ClaudeDesktop, desktop_entry(cli)),
            (
                AgentId::Codex,
                format!("[mcp_servers.toolcrab]\ncommand = \"{cli}\"\n"),
            ),
            (
                AgentId::OpenCode,
                format!("{{\"mcp\": {{\"toolcrab\": {{\"command\": [\"{cli}\", \"mcp\"]}}}}}}"),
            ),
        ] {
            self.write(&self.config(id), &text);
        }
        self.write(
            &self.settings(),
            &format!(
                "{{\"statusLine\": {{\"command\": \"'{cli}' claude-status-line\"}}, \"hooks\": \
                 {{\"Stop\": [{{\"hooks\": [{{\"command\": \"'{cli}' claude-hook\"}}]}}]}}}}"
            ),
        );
    }

    /// Every file and its bytes.
    fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut folders = vec![self.0.path().to_path_buf()];
        let mut files = BTreeMap::new();
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    files.insert(path.clone(), std::fs::read(path).unwrap());
                }
            }
        }
        files
    }

    fn holds_toolcrab(&self, file: &Path) -> bool {
        std::fs::read_to_string(file).unwrap().contains("toolcrab")
    }

    /// The end of the clean-up and its lines.
    fn clean_up(&self, outside: &Computer) -> (Result<(), String>, Vec<Line>) {
        let detection = |agent: &crate::agents::Agent| {
            let there = agent.id == AgentId::Codex && self.1.is_some();
            Detection {
                id: agent.id,
                installed: there,
                program: there.then(|| Found {
                    path: CODEX.into(),
                    source: Source::Path,
                }),
                config: None,
                chatgpt_app: false,
            }
        };
        let detections: Vec<Detection> = AGENTS.iter().map(detection).collect();
        let (kept_copy, saved) = (self.kept_copy(), self.saved());
        let mut real = Real {
            os: Os::CURRENT,
            system: self,
            detections: &detections,
            cli: &kept_copy,
            saved: &saved,
            outside,
        };
        let mut lines = Vec::new();
        let end = clean_up_with(&permit(), &mut real, &mut |line| lines.push(line));
        (end.map_err(|error| format!("{error:#}")), lines)
    }
}

impl System for Home {
    fn env(&self, name: &str) -> Option<String> {
        (name == "HOME").then(|| self.0.path().to_str().unwrap().into())
    }

    fn is_program(&self, path: &Path) -> bool {
        RealSystem.is_program(self.inside(path))
    }

    fn exists(&self, path: &Path) -> bool {
        RealSystem.exists(self.inside(path))
    }

    fn folders(&self, dir: &Path) -> Vec<PathBuf> {
        RealSystem.folders(self.inside(dir))
    }

    fn modified(&self, path: &Path) -> Option<SystemTime> {
        RealSystem.modified(self.inside(path))
    }

    fn login_shell(&self, _: &Path, _: &str) -> Option<String> {
        panic!("a shell was started")
    }

    fn shell_env(&self, _: &str) -> Option<String> {
        None
    }

    fn run(
        &self,
        program: &Path,
        _: &[OsString],
        _: &Path,
        _: &[u8],
        _: Duration,
    ) -> Result<Ran, String> {
        match &self.1 {
            Some(ran) if program == Path::new(CODEX) => Ok(ran.clone()),
            _ => panic!("{program:?} was started"),
        }
    }

    fn read_file(&self, path: &Path) -> io::Result<Option<Vec<u8>>> {
        if self.1.is_some() && path.starts_with(CODEX_FOR_ALL) {
            return Ok(None);
        }
        RealSystem.read_file(self.inside(path))
    }

    fn write_backup(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        RealSystem.write_backup(self.inside(path), bytes)
    }

    fn remove_file(&self, path: &Path) -> io::Result<bool> {
        RealSystem.remove_file(self.inside(path))
    }

    fn left_temps(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        RealSystem.left_temps(self.inside(path))
    }

    fn is_read_only(&self, path: &Path) -> bool {
        RealSystem.is_read_only(self.inside(path))
    }

    fn replace_file(
        &self,
        path: &Path,
        bytes: &[u8],
        expected: Option<&[u8]>,
    ) -> Result<(), ReplaceError> {
        RealSystem.replace_file(self.inside(path), bytes, expected)
    }

    fn processes(&self) -> Option<Vec<ProcessSample>> {
        panic!("the processes were listed")
    }

    fn process_args(&self, _: Pid) -> Option<Vec<String>> {
        panic!("a process was looked at")
    }
}

/// A computer whose start at login names a program that is gone, and what its removal gives.
fn login(removal: fn() -> EntryRemoval) -> Computer {
    let gone = EntryProgram::Path("/no/such/toolcrab".into());
    Computer::new(Some(Some(gone)), removal)
}

/// One line for each thing, in the order of the plan.
fn lines(became: impl Fn(What) -> Became) -> Vec<Line> {
    let agents = AGENTS.iter().flat_map(|agent| {
        let bridge = (agent.id == AgentId::ClaudeCode).then_some(What::Bridge(agent.id));
        bridge.into_iter().chain([What::Entry(agent.id)])
    });
    agents
        .chain([What::StartAtLogin])
        .map(|what| Line {
            what,
            became: became(what),
        })
        .collect()
}

#[test]
fn what_the_window_promises_goes_and_every_other_file_stays() {
    let home = Home::new("clean-up-all");
    home.connect(&home.gone());
    home.write(
        &home.saved(),
        &status_bridge::saved_text(Some("{\"command\": \"line.sh\"}")),
    );
    let (config_home, data) = (home.at(".config"), home.at("data"));
    let watcher = [
        WatcherPlaces::macos(home.0.path(), &data),
        WatcherPlaces::linux(&config_home, &data),
    ];
    for job_file in watcher.iter().flat_map(|places| &places.job_files) {
        home.write(job_file, "job");
    }
    home.write(&home.kept_copy(), "program");
    home.write(&data.join("history.db"), "the user's data");
    home.write(&home.at("Applications/.Toolcrab.app.old/x"), "leftover");
    let old_backup = home.at(".hermes/config.yaml.toolcrab-backup");
    home.write(&old_backup, "old");
    let before = home.files();

    let outside = login(|| EntryRemoval::Removed);
    let (end, told) = home.clean_up(&outside);
    assert_eq!(end, Ok(()));
    let expected = lines(|what| match what {
        What::Bridge(_) => Became::Removed(vec![Note::LineBack]),
        What::Entry(AgentId::Hermes) => Became::NothingThere,
        _ => Became::Removed(Vec::new()),
    });
    assert_eq!(told, expected);

    let mut edited: Vec<PathBuf> = [
        AgentId::ClaudeCode,
        AgentId::ClaudeDesktop,
        AgentId::Codex,
        AgentId::OpenCode,
    ]
    .map(|id| home.config(id))
    .into();
    edited.push(home.settings());
    for file in &edited {
        assert!(!home.holds_toolcrab(file), "{file:?}");
    }
    assert!(
        std::fs::read_to_string(home.settings())
            .unwrap()
            .contains("line.sh")
    );
    let after = home.files();
    let may_change = |path: &PathBuf| edited.contains(path) || *path == home.saved();
    for (path, bytes) in before.iter().filter(|(path, _)| !may_change(path)) {
        assert_eq!(after.get(path), Some(bytes), "{path:?}");
    }
    let backups: Vec<PathBuf> = edited.iter().map(|file| backup_path(file)).collect();
    for path in after.keys().filter(|path| !before.contains_key(*path)) {
        assert!(backups.contains(path), "a new file: {path:?}");
    }

    let asked: Vec<OsEntry> = outside
        .asked
        .borrow()
        .iter()
        .map(|(entry, _)| *entry)
        .collect();
    assert_eq!(asked, [OsEntry::Login]);
    assert_eq!(outside.resets.get(), 0);
    assert!(outside.taken.borrow().is_empty());
}

#[test]
fn a_second_run_finds_nothing() {
    let home = Home::new("clean-up-twice");
    home.connect(&home.gone());
    assert_eq!(home.clean_up(&login(|| EntryRemoval::Removed)).0, Ok(()));
    let (end, told) = home.clean_up(&login(|| EntryRemoval::NothingThere));
    assert_eq!(
        (end, told),
        (Ok(()), lines(|_| Became::NothingThere)),
        "also without any config file of Hermes"
    );
}

#[test]
fn a_failure_keeps_its_cause_and_stops_nothing_after_it() {
    let home = Home::new("clean-up-failures");
    home.connect(&home.gone());
    home.write(&home.settings(), "{");
    let gone = home.gone();
    home.write(
        &home.config(AgentId::Hermes),
        &format!(
            "mcp_servers:\n  toolcrab:\n    command: {}\n",
            gone.display()
        ),
    );
    let (end, told) = home.clean_up(&login(|| {
        EntryRemoval::Failed(io::Error::from(ErrorKind::PermissionDenied).into())
    }));
    assert_eq!(
        end,
        Err(
            "not removed: Claude Code status line and hooks, Hermes Agent MCP server, Login entry"
                .to_string()
        )
    );
    let whats = |lines: &[Line]| lines.iter().map(|line| line.what).collect::<Vec<_>>();
    assert_eq!(whats(&told), whats(&lines(|_| Became::NothingThere)));
    for Line { what, became } in told {
        match what {
            What::Bridge(_) => assert!(
                matches!(
                    &became,
                    Became::Failed {
                        cause: Cause::Agent(Error::Bridge(FileError::Syntax { path, .. })),
                        files,
                    } if *path == home.settings() && *files == [home.settings()]
                ),
                "{became:?}"
            ),
            What::Entry(AgentId::Hermes) => assert!(
                matches!(
                    &became,
                    Became::Failed {
                        cause: Cause::Agent(Error::EntryLeft(path) | Error::MayBeLeft(path)),
                        files,
                    } if *path == home.config(AgentId::Hermes)
                        && *files == [home.config(AgentId::Hermes)]
                ),
                "{became:?}"
            ),
            What::Entry(_) => assert_eq!(became, Became::Removed(Vec::new()), "{what:?}"),
            What::StartAtLogin => assert!(
                matches!(
                    &became,
                    Became::Failed { cause: Cause::Os(fault), files }
                        if fault.cause == fault::Cause::NoPermission && files.is_empty()
                ),
                "{became:?}"
            ),
            What::Models | What::Updates | What::Downloads => panic!("no folders here"),
        }
    }
}

#[test]
fn what_an_existing_toolcrab_added_stays_and_is_no_failure() {
    let home = Home::new("clean-up-other-copy");
    let other = home.at("dev/toolcrab");
    home.write(&other, "program");
    home.connect(&other);
    let before = home.files();
    let runs_other = || KeptFor::OtherProgram("/dev/toolcrab".into());
    let (end, told) = home.clean_up(&login(|| {
        EntryRemoval::Kept(KeptFor::OtherProgram("/dev/toolcrab".into()))
    }));
    assert_eq!(end, Ok(()));
    let expected = lines(|what| match what {
        What::Entry(AgentId::Hermes) => Became::NothingThere,
        What::StartAtLogin => Became::Kept(Kept::Login(runs_other())),
        _ => Became::Kept(Kept::OtherCopy),
    });
    assert_eq!(told, expected);
    assert_eq!(home.files(), before);
}

#[test]
fn a_start_at_login_that_is_not_understood_is_left_and_told() {
    let home = Home::new("clean-up-not-understood");
    let (end, told) = home.clean_up(&login(|| EntryRemoval::Kept(KeptFor::NotUnderstood)));
    assert_eq!(end, Err("not removed: Login entry".to_string()));
    let expected = lines(|what| match what {
        What::StartAtLogin => Became::Kept(Kept::Login(KeptFor::NotUnderstood)),
        _ => Became::NothingThere,
    });
    assert_eq!(told, expected);
}

/// The lines of this test's thread in the log that hold `part`.
fn logged_with(part: &str) -> Vec<String> {
    let mut lines = logged_here();
    lines.retain(|line| line.contains(part));
    lines
}

#[test]
fn a_config_file_that_cannot_be_read_is_logged_once_with_its_path_and_the_error() {
    capture_logs();
    let home = Home::new("clean-up-log-unreadable");
    home.connect(&home.gone());
    let config = home.config(AgentId::ClaudeDesktop);
    std::fs::remove_file(&config).unwrap();
    std::fs::create_dir(&config).unwrap();
    let reason = std::fs::read(&config).unwrap_err().to_string();
    let (end, told) = home.clean_up(&login(|| EntryRemoval::Removed));
    assert!(end.is_err());

    let lines = logged_with(config.to_str().unwrap());
    let [line] = &lines[..] else {
        panic!("not one line: {lines:?}")
    };
    assert!(line.contains("Claude Desktop MCP server"), "{line}");
    assert!(line.contains(&reason), "{line}");
    let entry = What::Entry(AgentId::ClaudeDesktop);
    let told = told.iter().find(|line| line.what == entry).unwrap();
    assert!(
        matches!(&told.became, Became::Failed { files, .. } if *files == [config]),
        "{told:?}"
    );
}

#[test]
fn a_failed_agent_is_logged_with_its_exit_code_and_none_of_its_words() {
    capture_logs();
    const SAID: &str = "MARKER-of-the-agent";
    for (code, how) in [
        (Some(41), "`/opt/bin/codex` failed with exit code 41"),
        (None, "`/opt/bin/codex` was ended by a signal"),
    ] {
        let ran = Ran {
            code,
            stdout: format!("{SAID} out"),
            stderr: format!("{SAID} err"),
        };
        let home = Home::with_codex("clean-up-log-agent", ran);
        home.connect(&home.gone());
        let (end, told) = home.clean_up(&login(|| EntryRemoval::Removed));
        let end = end.unwrap_err();
        assert_eq!(end, "not removed: Codex MCP server");

        let entry = What::Entry(AgentId::Codex);
        let told = told.iter().find(|line| line.what == entry).unwrap();
        assert!(
            matches!(
                &told.became,
                Became::Failed {
                    cause: Cause::Agent(Error::Run(RunError {
                        problem: Problem::Failed { stderr, .. },
                        ..
                    })),
                    files,
                } if stderr.contains(SAID) && *files == [home.config(AgentId::Codex)]
            ),
            "the window gets the words: {told:?}"
        );
        let expected = format!("removal watcher: Codex MCP server: {how}");
        assert_eq!(logged_with(how), [expected]);
        assert_eq!(logged_with(SAID), [""; 0]);
    }
}

#[test]
fn no_error_of_an_agent_brings_its_words_to_the_log() {
    const SAID: &str = "MARKER-of-the-agent";
    let run = |problem| {
        Error::Run(RunError {
            program: CODEX.into(),
            problem,
        })
    };
    let not_run = fault::Fault {
        cause: fault::Cause::Other,
        reason: "raw detail".into(),
    };
    let status = || Status::Blocked(SAID.into());
    let texts = [
        run(Problem::NoHome),
        run(Problem::NotRun(not_run)),
        run(Problem::NotUnderstood),
        run(Problem::TooOld { needs: "1.17.0" }),
        run(Problem::Failed {
            code: Some(2),
            stderr: SAID.into(),
        }),
        run(Problem::Failed {
            code: None,
            stderr: SAID.into(),
        }),
        Error::Removal(FileError::NoPath),
        Error::EntryLeft("/c".into()),
        Error::MayBeLeft("/c".into()),
        Error::NotRemoved,
        Error::NotInstalled,
        Error::CliUnknown,
        Error::Blocked(crate::agents::connect::Said {
            agent: AgentId::Codex,
            words: SAID.into(),
        }),
        Error::NotConfirmed {
            status: status(),
            said: crate::agents::connect::Said {
                agent: AgentId::Codex,
                words: SAID.into(),
            },
        },
    ]
    .map(|error| without_agents_words(&error));
    for (n, text) in texts.iter().enumerate() {
        assert!(!text.is_empty() && !text.contains(SAID), "{text}");
        assert!(!texts[..n].contains(text), "{text} twice");
    }
    assert!(texts[1].contains("raw detail"), "{}", texts[1]);
}

#[test]
fn a_status_line_that_is_not_back_is_logged_with_the_reason() {
    capture_logs();
    let home = Home::new("clean-up-log-line-lost");
    home.connect(&home.gone());
    std::fs::create_dir_all(home.saved()).unwrap();
    let reason = std::fs::read(home.saved()).unwrap_err().to_string();
    let (_, told) = home.clean_up(&login(|| EntryRemoval::Removed));
    assert!(
        matches!(&told[0].became, Became::Removed(notes) if matches!(notes[..], [Note::LineLost { .. }])),
        "{:?}",
        told[0]
    );
    let lines = logged_with(home.saved().to_str().unwrap());
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains(&reason), "{lines:?}");
}

#[test]
fn a_clean_up_without_a_failure_logs_nothing() {
    let quiet = [
        Became::Removed(vec![Note::LineBack, Note::OtherCopyStays]),
        Became::NothingThere,
        Became::Kept(Kept::OtherCopy),
        Became::Kept(Kept::Login(KeptFor::NotUnderstood)),
    ];
    for became in quiet {
        let what = What::Bridge(AgentId::ClaudeCode);
        let line = Line { what, became };
        assert_eq!(line.for_log(), None, "{line:?}");
    }
}

#[test]
fn the_files_of_a_failure_are_those_that_the_uninstall_names() {
    const JSON: &str = "/home/me/.config/opencode/opencode.json";
    const JSONC: &str = "/home/me/.config/opencode/opencode.jsonc";
    const MOVED: &str = "/cfg/opencode/opencode.jsonc";
    let outside = login(|| panic!("the start at login was removed"));
    let moved = || {
        unix_home()
            .env("XDG_CONFIG_HOME", "/cfg")
            .env("CODEX_HOME", "/cfg")
    };
    let (opencode, codex) = (AgentId::OpenCode, AgentId::Codex);
    for (id, system, expected) in [
        (opencode, unix_home(), vec![JSON]),
        (opencode, unix_home().file(JSON, "{"), vec![JSON]),
        (opencode, unix_home().file(JSONC, "{"), vec![JSONC]),
        (
            opencode,
            unix_home().file(JSON, "{").file(JSONC, "{"),
            vec![JSON, JSONC],
        ),
        (
            opencode,
            moved().file(JSON, "{").file(MOVED, "{"),
            vec![MOVED],
        ),
        (codex, unix_home(), vec!["/home/me/.codex/config.toml"]),
        (codex, moved(), vec!["/cfg/config.toml"]),
        (opencode, FakeSystem::default(), vec![]),
    ] {
        let real = Real {
            os: Os::Linux,
            system: &system,
            detections: &[],
            cli: Path::new("/data/removal/toolcrab"),
            saved: Path::new("/data/saved.json"),
            outside: &outside,
        };
        let expected: Vec<PathBuf> = expected.into_iter().map(PathBuf::from).collect();
        assert_eq!(real.configs(id), expected);
        assert_eq!(files_of(&real, What::Entry(id)), expected);
    }
}

#[test]
fn of_two_config_files_only_those_that_hold_the_entry_or_cannot_be_read_are_named() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum File {
        Clean,
        /// The removed program's entry, which goes.
        Ours,
        /// The removed program's entry, in a file that cannot be changed.
        OursReadOnly,
        /// The entry of a program that exists.
        Others,
        Broken,
        Unreadable,
    }
    use File::*;
    for (n, (json, jsonc, named)) in [
        (OursReadOnly, Clean, [true, false]),
        (Clean, OursReadOnly, [false, true]),
        (OursReadOnly, OursReadOnly, [true, true]),
        (OursReadOnly, Ours, [true, false]),
        (OursReadOnly, Others, [true, false]),
        (Others, OursReadOnly, [false, true]),
        (Unreadable, Clean, [true, false]),
        (Clean, Unreadable, [false, true]),
        (Unreadable, Ours, [true, false]),
        (Unreadable, Others, [true, false]),
        (Broken, Clean, [true, false]),
        (Clean, Broken, [false, true]),
        (Unreadable, OursReadOnly, [true, true]),
        (Unreadable, Unreadable, [true, true]),
    ]
    .into_iter()
    .enumerate()
    {
        let home = Home::new(&format!("clean-up-two-files-{n}"));
        let other = home.at("dev/toolcrab");
        home.write(&other, "program");
        let entry = |program: &Path| {
            let program = program.display();
            format!("{{\"mcp\": {{\"toolcrab\": {{\"command\": [\"{program}\", \"mcp\"]}}}}}}")
        };
        let path = home.config(AgentId::OpenCode);
        let paths = [path.clone(), path.with_extension("jsonc")];
        for (path, file) in paths.iter().zip([json, jsonc]) {
            match file {
                Clean => home.write(path, "{}"),
                Ours | OursReadOnly => home.write(path, &entry(&home.gone())),
                Others => home.write(path, &entry(&other)),
                Broken => home.write(path, "{"),
                Unreadable => std::fs::create_dir_all(home.inside(path)).unwrap(),
            }
            if file == OursReadOnly {
                let mut permissions = std::fs::metadata(path).unwrap().permissions();
                permissions.set_readonly(true);
                std::fs::set_permissions(path, permissions).unwrap();
            }
        }
        let (end, told) = home.clean_up(&login(|| EntryRemoval::NothingThere));
        assert_eq!(end, Err("not removed: OpenCode MCP server".to_string()));
        let entry = What::Entry(AgentId::OpenCode);
        let told = told.into_iter().find(|line| line.what == entry).unwrap();
        let Became::Failed { files, .. } = told.became else {
            panic!("{json:?} {jsonc:?}: {told:?}")
        };
        let expected: Vec<PathBuf> = paths
            .into_iter()
            .zip(named)
            .filter_map(|(path, named)| named.then_some(path))
            .collect();
        assert_eq!(files, expected, "{json:?} {jsonc:?}");
    }
}

#[test]
fn two_clean_config_files_are_both_named_and_the_other_things_have_their_own() {
    let home = Home::new("clean-up-files");
    let outside = login(|| EntryRemoval::NothingThere);
    let (kept_copy, saved) = (home.kept_copy(), home.saved());
    let real = Real {
        os: Os::CURRENT,
        system: &home,
        detections: &[],
        cli: &kept_copy,
        saved: &saved,
        outside: &outside,
    };
    let json = home.config(AgentId::OpenCode);
    let jsonc = json.with_extension("jsonc");
    home.write(&json, "{}");
    home.write(&jsonc, "{}");
    let entry = What::Entry(AgentId::OpenCode);
    assert_eq!(files_of(&real, entry), [json, jsonc]);
    let bridge = What::Bridge(AgentId::ClaudeCode);
    assert_eq!(files_of(&real, bridge), [home.settings()]);
    assert!(files_of(&real, What::StartAtLogin).is_empty());
}

/// Fills Toolcrab's folder of `home` as a Mac has it, with models and updates, and gives a computer
/// that deletes there.
fn with_downloads(home: &Home) -> Computer {
    let data = home.at("data");
    for (name, text) in [
        ("config.toml", "settings"),
        ("clipboard/history", "history"),
        ("dictation/one.wav", "recording"),
        (status_bridge::SAVED_FILE, "{}"),
        ("removal/0.5.0/toolcrab", "program"),
        ("models/voice/one.bin", "1234567890"),
        ("updates/new.zip", "123"),
    ] {
        home.write(&data.join(name), text);
    }
    Computer {
        on_disk: Some(AppDirs {
            config: data.clone(),
            data: data.clone(),
            state: data.clone(),
            cache: data,
            runtime: None,
        }),
        ..Computer::new(Some(None), || EntryRemoval::NothingThere)
    }
}

/// What became of the downloads.
fn of_downloads(lines: Vec<Line>) -> Vec<(What, Became)> {
    let lines = lines.into_iter().map(|line| (line.what, line.became));
    lines
        .filter(|(what, _)| matches!(what, What::Models | What::Updates | What::Downloads))
        .collect()
}

#[test]
fn remove_deletes_the_downloaded_models_and_updates_and_none_of_the_persons_files() {
    let home = Home::new("clean-up-downloads");
    let outside = with_downloads(&home);
    let [models, updates] = ["models", "updates"].map(|name| home.at("data").join(name));
    let mut wanted = home.files();
    wanted.retain(|path, _| !path.starts_with(&models) && !path.starts_with(&updates));
    assert_eq!(wanted.len(), 5);

    let (end, told) = home.clean_up(&outside);
    assert_eq!(end, Ok(()));
    let removed = || Became::Removed(Vec::new());
    assert_eq!(
        of_downloads(told),
        [(What::Models, removed()), (What::Updates, removed())]
    );
    assert!(!models.exists() && !updates.exists());
    assert_eq!(home.files(), wanted);

    let (end, told) = home.clean_up(&outside);
    assert_eq!(end, Ok(()), "a second run");
    assert_eq!(
        of_downloads(told),
        [(What::Downloads, Became::NothingThere)]
    );
}

#[test]
fn a_linked_models_folder_is_kept_and_named_and_is_no_failure() {
    let home = Home::new("clean-up-linked-models");
    let outside = with_downloads(&home);
    let (models, elsewhere) = (home.at("data/models"), home.at("elsewhere"));
    std::fs::rename(&models, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &models).unwrap();
    let (end, told) = home.clean_up(&outside);
    assert_eq!(end, Ok(()));
    assert_eq!(
        of_downloads(told),
        [
            (What::Models, Became::Kept(Kept::Link(models.clone()))),
            (What::Updates, Became::Removed(Vec::new())),
        ]
    );
    assert!(models.is_symlink(), "the link itself stays");
    assert!(elsewhere.join("voice/one.bin").exists());
}

#[test]
fn downloads_that_are_not_deleted_are_a_failure_with_the_folder_to_delete() {
    let home = Home::new("clean-up-downloads-stay");
    let refused = Computer {
        files_stay: true,
        ..with_downloads(&home)
    };
    let (end, told) = home.clean_up(&refused);
    let end = end.unwrap_err();
    for name in ["models", "updates"] {
        assert!(end.contains(&format!("Downloaded {name} ")), "{end}");
    }
    let told = of_downloads(told);
    let failed = |name: &str| Became::Failed {
        cause: Cause::Os(fault::Fault::other("in use")),
        files: vec![home.at("data").join(name)],
    };
    assert_eq!(
        told,
        [
            (What::Models, failed("models")),
            (What::Updates, failed("updates")),
        ]
    );
}

#[test]
fn a_test_build_does_not_look_at_the_real_downloads() {
    assert_eq!(downloads(), None);
}

#[test]
fn only_what_the_clean_up_does_has_a_line() {
    let none = |item: Item, outcome: Outcome| {
        assert_eq!(Line::of(&item, outcome, |_| Vec::new()), None, "{item}");
    };
    for item in [
        Item::OsEntry(OsEntry::Watcher),
        Item::OsEntry(OsEntry::Menu),
        Item::Temp("/t".into()),
        Item::Backup("/b".into()),
        Item::App,
        Item::Helpers,
        Item::Volumes,
        Item::Permissions,
        Item::Leftover("/l".into()),
        Item::OwnFiles("/d".into()),
        Item::Program("/p".into()),
    ] {
        none(item, Outcome::Removed(Vec::new()));
    }
    let entry = Item::Entry(AgentId::Codex);
    none(entry.clone(), Outcome::Kept(Keep::AppRuns));
    let untold = Outcome::Failed {
        why: Some("Boom.".into()),
        by_hand: "Do it.".into(),
        cause: None,
    };
    none(entry, untold);
}
