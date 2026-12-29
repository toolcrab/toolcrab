use std::cell::RefCell;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;
use toolcrab_ipc::{NotRunning, Request, Response};
use toolcrab_platform::{EntryProgram, EntryRemoval, KeptFor, Pid, ProcessSample, StopMode};

use super::facts::{EntrySeen, Facts, os_entries};
use super::plan::{Expect, Item, Keep, OsEntry, Work, plan};
use super::quit::Outside;
use super::*;
use crate::agents::Os;
use crate::agents::tests::{FakeSystem, unix_home};
use crate::ui_commands::APP_QUIT;

const SYSTEMS: [Os; 3] = [Os::Linux, Os::Mac, Os::Windows];

/// A program that exists.
fn other() -> PathBuf {
    std::env::current_exe().unwrap()
}

fn this() -> PathBuf {
    other().with_file_name("toolcrab-that-is-not-there")
}

/// A computer without helpers, where every entry starts `starts` (`None`: it cannot be read) and
/// `removal` tells what a removal gives.
struct Computer {
    app_stays: bool,
    knows_itself: bool,
    starts: Option<Option<EntryProgram>>,
    removal: fn() -> EntryRemoval,
    asked: RefCell<Vec<(OsEntry, PathBuf)>>,
}

impl Computer {
    fn new(starts: Option<Option<EntryProgram>>, removal: fn() -> EntryRemoval) -> Self {
        Computer {
            app_stays: false,
            knows_itself: true,
            starts,
            removal,
            asked: RefCell::default(),
        }
    }
}

impl Outside for Computer {
    fn send(&self, request: &Request, _: Duration) -> anyhow::Result<Response> {
        if !self.app_stays {
            return Err(NotRunning.into());
        }
        Ok(if request.command == APP_QUIT {
            Response::failure("unknown_command", "no such command")
        } else {
            Response::success(Value::Null)
        })
    }

    fn processes(&self) -> Option<Vec<ProcessSample>> {
        Some(Vec::new())
    }

    fn args(&self, _: Pid) -> Option<Vec<String>> {
        None
    }

    fn appimage(&self, _: Pid) -> Option<PathBuf> {
        None
    }

    fn stop(&self, _: Pid, _: StopMode) -> anyhow::Result<()> {
        unreachable!()
    }

    fn now(&self) -> Instant {
        Instant::now()
    }

    fn pause(&self, _: Duration) {
        unreachable!()
    }

    fn program(&self) -> io::Result<PathBuf> {
        if self.knows_itself {
            Ok(this())
        } else {
            Err(io::Error::other("no path"))
        }
    }

    fn entry_program(&self, _: OsEntry) -> anyhow::Result<Option<EntryProgram>> {
        self.starts
            .clone()
            .ok_or_else(|| anyhow::anyhow!("no read"))
    }

    fn remove_entry(&self, entry: OsEntry, program: &Path) -> EntryRemoval {
        self.asked.borrow_mut().push((entry, program.into()));
        (self.removal)()
    }
}

fn real<'a>(os: Os, system: &'a FakeSystem, outside: &'a Computer) -> Real<'a> {
    Real {
        os,
        system,
        detections: &[],
        cli: Path::new("/apps/toolcrab"),
        saved: Path::new("/data/saved.json"),
        outside,
    }
}

/// The exit code, and what went to stdout and to stderr.
fn removed(os: Os, computer: &Computer) -> (i32, String, String) {
    let (system, mut out, mut err) = (unix_home(), Vec::new(), Vec::new());
    let exit = remove(
        Scope::Everything,
        &mut real(os, &system, computer),
        &mut out,
        &mut err,
    );
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (exit, text(out), text(err))
}

fn names(os: Os) -> &'static [&'static str] {
    match os {
        Os::Linux => &["Login entry", "Apps menu entry and icon"],
        Os::Mac | Os::Windows => &["Login entry"],
    }
}

fn lines(os: Os, text: &str) -> String {
    let line = |name: &&str| format!("{name}: {text}\n");
    names(os).iter().map(line).collect()
}

fn path(path: PathBuf) -> Option<Option<EntryProgram>> {
    Some(Some(EntryProgram::Path(path)))
}

#[test]
fn an_entry_is_told_by_the_program_it_starts() {
    let kept = EntrySeen::Kept;
    for (starts, seen) in [
        (Some(None), EntrySeen::Nothing),
        (path(this()), EntrySeen::Ours),
        (path(this().with_file_name("gone")), EntrySeen::Ours),
        (path(other()), kept(KeptFor::OtherProgram(other()))),
        (path("toolcrab".into()), kept(KeptFor::NotUnderstood)),
        (
            Some(Some(EntryProgram::NotUnderstood)),
            kept(KeptFor::NotUnderstood),
        ),
        (None, EntrySeen::Unsure),
    ] {
        let computer = Computer::new(starts.clone(), || unreachable!());
        let both = [OsEntry::Login, OsEntry::Menu].map(|entry| (entry, seen.clone()));
        assert_eq!(os_entries(Os::Linux, &computer), both, "{starts:?}");
        for os in [Os::Mac, Os::Windows] {
            assert_eq!(os_entries(os, &computer), both[..1], "{starts:?}");
        }
    }
    let lost = Computer {
        knows_itself: false,
        ..Computer::new(path(this()), || unreachable!())
    };
    assert_eq!(
        os_entries(Os::Mac, &lost),
        [(OsEntry::Login, EntrySeen::Unsure)]
    );
}

#[test]
fn the_entries_come_after_the_quit_and_only_in_the_whole_uninstall() {
    let other = KeptFor::OtherProgram("/x".into());
    for (seen, expect, keep) in [
        (EntrySeen::Nothing, Some(Expect::NothingThere), None),
        (EntrySeen::Ours, Some(Expect::Remove), None),
        (EntrySeen::Unsure, Some(Expect::Unsure), None),
        (EntrySeen::Kept(other.clone()), None, Some(other)),
        (
            EntrySeen::Kept(KeptFor::NotUnderstood),
            None,
            Some(KeptFor::NotUnderstood),
        ),
    ] {
        for os in SYSTEMS {
            let of = OsEntry::of(os);
            let facts = Facts {
                entries: of.iter().map(|entry| (*entry, seen.clone())).collect(),
                ..Facts::default()
            };
            let all = plan(&facts, Scope::Everything);
            let works: Vec<Work> = all.steps.iter().map(|step| step.work).collect();
            let mut expected = vec![Work::Backups, Work::Quit];
            expected.extend(of.iter().map(|entry| Work::OsEntry(*entry)));
            assert_eq!(works, expected);
            for (step, entry) in all.steps[2..].iter().zip(of) {
                let items = expect.map(|expect| (Item::OsEntry(*entry), expect));
                assert_eq!(step.items, Vec::from_iter(items), "{seen:?}");
            }
            let kept = of.iter().filter_map(|entry| {
                let keep = Keep::Entry(keep.clone()?);
                Some((Item::OsEntry(*entry), keep))
            });
            assert_eq!(all.kept, kept.collect::<Vec<_>>());

            let only = plan(&facts, Scope::Integrations);
            assert_eq!(only.steps.len(), 1, "{only:?}");
            assert_eq!(only.kept, []);
        }
    }
}

#[test]
fn an_app_that_stays_keeps_every_entry_and_the_report_says_so() {
    for starts in [
        path(this()),
        path(other()),
        Some(Some(EntryProgram::NotUnderstood)),
        Some(None),
        None,
    ] {
        for os in SYSTEMS {
            let computer = Computer {
                app_stays: true,
                ..Computer::new(starts.clone(), || EntryRemoval::Removed)
            };
            let (exit, out, err) = removed(os, &computer);
            assert_eq!(computer.asked.take(), [], "{starts:?}");
            assert_eq!(exit, EXIT_COMMAND_ERROR);
            let (app, rest) = out.split_once('\n').unwrap();
            assert!(app.starts_with("Toolcrab: still running. "), "{app}");
            assert_eq!(rest, lines(os, "not removed: Toolcrab is still running"));
            assert_eq!(out, err);
        }
    }
}

#[test]
fn what_became_of_an_entry_has_its_line_and_its_exit_code() {
    type Case = (fn() -> EntryRemoval, i32, String);
    let cases: [Case; 5] = [
        (|| EntryRemoval::Removed, EXIT_OK, "removed".into()),
        (
            || EntryRemoval::NothingThere,
            EXIT_OK,
            "nothing there".into(),
        ),
        (
            || EntryRemoval::Kept(KeptFor::OtherProgram(other())),
            EXIT_OK,
            format!("kept, it starts another program: {}", other().display()),
        ),
        (
            || EntryRemoval::Kept(KeptFor::NotUnderstood),
            EXIT_COMMAND_ERROR,
            "kept, because it cannot be told which program it starts. Delete it by hand if it is \
             Toolcrab's."
                .into(),
        ),
        (
            || EntryRemoval::Failed(anyhow::anyhow!("denied").context("cannot remove /e")),
            EXIT_COMMAND_ERROR,
            "failed: cannot remove /e: denied. Run this again, or take Toolcrab out of ".into(),
        ),
    ];
    for (removal, code, text) in cases {
        for os in SYSTEMS {
            let computer = Computer::new(path(this()), removal);
            let (exit, out, err) = removed(os, &computer);
            assert_eq!(exit, code, "{out}");
            let asked: Vec<_> = OsEntry::of(os).iter().map(|one| (*one, this())).collect();
            assert_eq!(computer.asked.take(), asked);
            let told: Vec<&str> = out.lines().skip(2).collect();
            assert_eq!(told.len(), names(os).len(), "{out}");
            for (line, name) in told.iter().zip(names(os)) {
                assert!(line.starts_with(&format!("{name}: {text}")), "{line}");
                assert_eq!(err.contains(line), code != EXIT_OK, "{err}");
            }
        }
    }
    let lost = Computer {
        knows_itself: false,
        ..Computer::new(path(this()), || EntryRemoval::Removed)
    };
    let (exit, _, err) = removed(Os::Linux, &lost);
    assert_eq!((exit, lost.asked.take()), (EXIT_COMMAND_ERROR, vec![]));
    assert_eq!(
        err,
        "Login entry: failed: no path. Run this again, or take Toolcrab out of the programs that \
         start at login yourself.\n\
         Apps menu entry and icon: failed: no path. Run this again, or take Toolcrab out of your \
         apps menu yourself.\n"
    );
}

#[test]
fn a_dry_run_tells_the_entries_and_removes_none() {
    let system = unix_home();
    for (starts, text) in [
        (path(this()), "would be removed".to_string()),
        (Some(None), "nothing there".into()),
        (
            path(other()),
            format!("kept, it starts another program: {}", other().display()),
        ),
        (
            Some(Some(EntryProgram::NotUnderstood)),
            "kept, because it cannot be told which program it starts. Delete it by hand if it is \
             Toolcrab's."
                .into(),
        ),
        (
            None,
            "would be checked: what can be removed shows only when it is done".into(),
        ),
    ] {
        for os in SYSTEMS {
            let computer = Computer::new(starts.clone(), || EntryRemoval::Removed);
            let mut out = Vec::new();
            let exit = dry_run(Scope::Everything, &real(os, &system, &computer), &mut out);
            assert_eq!(exit, EXIT_OK);
            assert_eq!(
                String::from_utf8(out).unwrap(),
                format!(
                    "Dry run, nothing is changed.\n\
                     Toolcrab: not running\n\
                     Toolcrab's helper processes: none running\n{}",
                    lines(os, &text)
                )
            );
            assert_eq!(computer.asked.take(), []);
        }
    }
}
