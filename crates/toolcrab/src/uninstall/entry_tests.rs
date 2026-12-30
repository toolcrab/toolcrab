use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;
use toolcrab_ipc::{NotRunning, Request, Response};
use toolcrab_platform::{
    AppDirs, EntryProgram, EntryRemoval, KeptFor, PermissionsReset, Pid, ProcessSample, StopMode,
    VolumesBack,
};
use toolcrab_update::install::Install;

use super::data::{OwnData, own_data};
use super::facts::{EntrySeen, Facts, os_entries};
use super::plan::{Expect, Item, Keep, OsEntry, Work, plan};
use super::plan_tests::run_as_told;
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

const JOB: &str = "/home/me/jobs/watcher";
const KEPT_COPY: &str = "/home/me/data/removal";

/// The program of an entry, if there is one; `None`: it cannot be read.
type Starts = Option<Option<EntryProgram>>;

/// A computer without helpers, where every entry starts `starts` (`None`: it cannot be read) and
/// `removal` tells what a removal gives.
pub(crate) struct Computer {
    pub app_stays: bool,
    pub knows_itself: bool,
    pub starts: Option<Option<EntryProgram>>,
    /// What the watcher answers instead of `starts` and `removal`.
    pub watcher: Option<(Starts, fn() -> EntryRemoval)>,
    /// `None`: a build without a watcher.
    pub watcher_parts: Option<Vec<PathBuf>>,
    /// Whether the icon of the menu entry is there (`None`: it cannot be looked at). One without an
    /// entry can be removed.
    pub icon: Option<bool>,
    pub removal: fn() -> EntryRemoval,
    pub asked: RefCell<Vec<(OsEntry, PathBuf)>>,
    /// The programs of the processes.
    pub running: Vec<PathBuf>,
    /// The ids of the app bundles; one that is not here cannot be read.
    pub ids: HashMap<PathBuf, &'static str>,
    pub reset: fn() -> PermissionsReset,
    pub resets: Cell<usize>,
    /// The AppImage that this process runs from.
    pub appimage: Option<PathBuf>,
    /// The names in every folder, or why it cannot be listed.
    pub beside: Result<Vec<OsString>, io::ErrorKind>,
    /// No file can be trashed or deleted.
    pub files_stay: bool,
    /// A move to the Trash never returns.
    pub trash_ends: bool,
    /// What was asked to be trashed or deleted.
    pub taken: RefCell<Vec<(&'static str, PathBuf)>>,
    /// How this copy was installed. The Windows installer's has no line of its own.
    pub install: Install,
    /// The folders with Toolcrab's own files (`None`: their paths cannot be told).
    pub own_data: Option<OwnData>,
    /// Folders on the disk, which `own_data` and a delete use instead.
    pub on_disk: Option<AppDirs>,
    /// A delete says that it worked and leaves all there.
    pub delete_lies: bool,
}

impl Computer {
    pub fn new(starts: Option<Option<EntryProgram>>, removal: fn() -> EntryRemoval) -> Self {
        Computer {
            app_stays: false,
            knows_itself: true,
            starts,
            watcher: None,
            watcher_parts: Some([JOB, KEPT_COPY].map(PathBuf::from).into()),
            icon: Some(false),
            removal,
            asked: RefCell::default(),
            running: Vec::new(),
            ids: HashMap::new(),
            reset: || panic!("the permissions were reset"),
            resets: Cell::default(),
            appimage: None,
            beside: Ok(Vec::new()),
            files_stay: false,
            trash_ends: false,
            taken: RefCell::default(),
            install: Install::WindowsInstaller,
            own_data: Some(OwnData::default()),
            on_disk: None,
            delete_lies: false,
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
        let sample = |(at, path): (usize, &PathBuf)| ProcessSample {
            pid: Pid(u32::MAX - at as u32),
            ppid: Pid(1),
            uid: 501,
            name: "toolcrab".into(),
            path: Some(path.to_string_lossy().into_owned()),
            started_us: 1,
            cpu_ns: None,
            resident: 0,
        };
        Some(self.running.iter().enumerate().map(sample).collect())
    }

    fn args(&self, _: Pid) -> Option<Vec<String>> {
        None
    }

    fn appimage(&self, pid: Pid) -> Option<PathBuf> {
        let me = pid == Pid(std::process::id());
        self.appimage.clone().filter(|_| me)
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

    fn volumes_left(&self) -> bool {
        false
    }

    fn give_volumes_back(&self) -> anyhow::Result<VolumesBack> {
        unreachable!()
    }

    fn program(&self) -> io::Result<PathBuf> {
        if self.knows_itself {
            Ok(this())
        } else {
            Err(io::Error::other("no path"))
        }
    }

    fn entry_program(&self, entry: OsEntry) -> anyhow::Result<Option<EntryProgram>> {
        let starts = match &self.watcher {
            Some((watched, _)) if entry == OsEntry::Watcher => watched,
            _ => &self.starts,
        };
        starts.clone().ok_or_else(|| anyhow::anyhow!("no read"))
    }

    fn watcher_parts(&self) -> Option<Vec<PathBuf>> {
        self.watcher_parts.clone()
    }

    fn menu_icon_there(&self) -> anyhow::Result<bool> {
        self.icon.ok_or_else(|| anyhow::anyhow!("no look"))
    }

    fn remove_entry(&self, entry: OsEntry, program: &Path) -> EntryRemoval {
        self.asked.borrow_mut().push((entry, program.into()));
        let lone_icon = matches!(self.starts, Some(None)) && self.icon == Some(true);
        if entry == OsEntry::Menu && lone_icon {
            return EntryRemoval::Removed;
        }
        match self.watcher {
            Some((_, removal)) if entry == OsEntry::Watcher => removal(),
            _ => (self.removal)(),
        }
    }

    fn app_folders(&self) -> Vec<PathBuf> {
        ["/Applications", "/home/me/Applications"]
            .map(PathBuf::from)
            .into()
    }

    fn bundle_id(&self, app: &Path) -> Option<String> {
        self.ids.get(app).map(|id| id.to_string())
    }

    fn reset_permissions(&self) -> PermissionsReset {
        self.resets.set(self.resets.get() + 1);
        (self.reset)()
    }

    fn names_in(&self, _: &Path) -> io::Result<Vec<OsString>> {
        self.beside.clone().map_err(io::Error::from)
    }

    fn trash(&self, path: &Path) -> anyhow::Result<()> {
        self.taken.borrow_mut().push(("trash", path.into()));
        assert!(!self.trash_ends, "the process ends here");
        anyhow::ensure!(!self.files_stay, "no Trash");
        Ok(())
    }

    fn delete(&self, path: &Path) -> io::Result<()> {
        self.taken.borrow_mut().push(("delete", path.into()));
        if self.files_stay {
            return Err(io::Error::other("in use"));
        }
        if self.on_disk.is_some() {
            let endpoint = toolcrab_ipc::Endpoint::UnixPath("/no.sock".into());
            return Here { endpoint }.delete(path);
        }
        Ok(())
    }

    fn install(&self) -> Install {
        self.install.clone()
    }

    fn own_data(&self) -> anyhow::Result<OwnData> {
        if let Some(dirs) = &self.on_disk {
            return own_data(dirs);
        }
        let told = self.own_data.clone();
        let mut told = told.ok_or_else(|| anyhow::anyhow!("data is not an absolute path"))?;
        if !self.files_stay && !self.delete_lies {
            let taken = self.taken.borrow();
            let is_gone = |path: &PathBuf| taken.contains(&("delete", path.clone()));
            told.downloads.retain(|folder| !is_gone(&folder.path));
        }
        Ok(told)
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
        Os::Linux => &[WATCHER, "Login entry", "Apps menu entry and icon"],
        Os::Mac => &[WATCHER, "Login entry"],
        Os::Windows => &["Login entry"],
    }
}

const WATCHER: &str = "Removal watcher";
const UNTOLD_START: &str = "kept, because it cannot be told which program it starts. Delete it by \
                            hand if it is Toolcrab's.";
const UNTOLD_WATCH: &str = "kept, because it cannot be told which program it watches. Delete it by \
                            hand if you have no other copy of Toolcrab.";

fn starts_other() -> String {
    format!("kept, it starts another program: {}", other().display())
}

fn watches_other() -> String {
    format!("kept, it watches another program: {}", other().display())
}

/// The line of the other apps' volumes with `text`, on the systems that have it.
fn volumes_line(os: Os, text: &str) -> String {
    match os {
        Os::Mac => String::new(),
        Os::Linux | Os::Windows => format!("Volumes of other apps: {text}\n"),
    }
}

/// The line of every entry: `text`, and `of_watcher` for the watcher.
fn lines(os: Os, text: &str, of_watcher: &str) -> String {
    let line = |name: &&str| {
        let text = if *name == WATCHER { of_watcher } else { text };
        format!("{name}: {text}\n")
    };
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
        let all = [OsEntry::Watcher, OsEntry::Login, OsEntry::Menu];
        let all = all.map(|entry| (entry, seen.clone()));
        assert_eq!(os_entries(Os::Linux, &computer), all, "{starts:?}");
        assert_eq!(os_entries(Os::Mac, &computer), all[..2], "{starts:?}");
        assert_eq!(os_entries(Os::Windows, &computer), all[1..2], "{starts:?}");
    }
    let lost = Computer {
        knows_itself: false,
        ..Computer::new(path(this()), || unreachable!())
    };
    assert_eq!(
        os_entries(Os::Mac, &lost),
        [
            (OsEntry::Watcher, EntrySeen::Unsure),
            (OsEntry::Login, EntrySeen::Unsure)
        ]
    );
}

#[test]
fn the_watcher_goes_right_after_the_quit_and_the_volumes() {
    use OsEntry::{Login, Menu, Watcher};
    let image = "/home/me/Toolcrab.AppImage";
    let (backups, quit, volumes) = (Work::Backups, Work::Quit, Work::Volumes);
    let (leftovers, program) = (Work::Leftovers, Work::Program);
    let (downloads, own_files) = (Work::Downloads, Work::OwnFiles);
    let [watcher, login, menu] = [Watcher, Login, Menu].map(Work::OsEntry);
    let system = unix_home().path(image);
    let on_linux = || Computer {
        install: Install::AppImage(image.into()),
        appimage: Some(image.into()),
        ..Computer::new(Some(None), || EntryRemoval::NothingThere)
    };
    let without = Computer {
        watcher_parts: None,
        ..on_linux()
    };
    let windows = Computer::new(Some(None), || EntryRemoval::NothingThere);
    let with = on_linux();
    for (os, computer, expected) in [
        (
            Os::Linux,
            &with,
            vec![
                backups, quit, volumes, watcher, login, menu, leftovers, downloads, own_files,
                program,
            ],
        ),
        (
            Os::Linux,
            &without,
            vec![
                backups, quit, volumes, login, menu, leftovers, downloads, own_files, program,
            ],
        ),
        (
            Os::Windows,
            &windows,
            vec![backups, quit, volumes, login, downloads, own_files],
        ),
    ] {
        let steps = |scope| {
            let mut real = real(os, &system, computer);
            real.cli = Path::new(image);
            let steps = planned(scope, &real).steps;
            steps.into_iter().map(|step| step.work).collect::<Vec<_>>()
        };
        assert_eq!(steps(Scope::Everything), expected);
        assert_eq!(steps(Scope::Integrations), [backups]);
    }
}

#[test]
fn the_run_does_with_the_watcher_what_the_preview_told() {
    type Case = (Starts, fn() -> EntryRemoval, String, String, i32);
    let gone = || EntryRemoval::Removed;
    let would = || "would be removed".to_string();
    let cases: [Case; 6] = [
        (
            Some(None),
            || EntryRemoval::NothingThere,
            "nothing there".into(),
            "nothing there".into(),
            EXIT_OK,
        ),
        (path(this()), gone, would(), "removed".into(), EXIT_OK),
        (
            path(this().with_file_name("gone")),
            gone,
            would(),
            "removed".into(),
            EXIT_OK,
        ),
        (
            path(other()),
            || EntryRemoval::Kept(KeptFor::OtherProgram(other())),
            watches_other(),
            watches_other(),
            EXIT_OK,
        ),
        (
            Some(Some(EntryProgram::NotUnderstood)),
            || EntryRemoval::Kept(KeptFor::NotUnderstood),
            UNTOLD_WATCH.into(),
            UNTOLD_WATCH.into(),
            EXIT_COMMAND_ERROR,
        ),
        (
            None,
            || EntryRemoval::Failed(anyhow::anyhow!("no answer")),
            "would be checked: what can be removed shows only when it is done".into(),
            "failed: no answer. Run this again, or delete".into(),
            EXIT_COMMAND_ERROR,
        ),
    ];
    for (watched, removal, previewed, became, code) in cases {
        for os in [Os::Linux, Os::Mac] {
            let name = format!("{watched:?} on {os:?}");
            let computer = Computer {
                watcher: Some((watched.clone(), removal)),
                ..Computer::new(Some(None), || EntryRemoval::NothingThere)
            };
            let system = unix_home();
            let mut preview = Vec::new();
            dry_run(
                Scope::Everything,
                &real(os, &system, &computer),
                &mut preview,
            );
            let preview = String::from_utf8(preview).unwrap();
            assert_eq!(computer.asked.take(), [], "{name}");
            let (exit, out, _) = removed(os, &computer);
            assert_eq!(exit, code, "{name}");
            let of_watcher = |text: &str| {
                let start = format!("{WATCHER}: ");
                let mut lines = text.lines().filter_map(|line| line.strip_prefix(&start));
                let line = lines.next().unwrap_or_default().to_string();
                assert_eq!(lines.next(), None, "{name}");
                line
            };
            assert_eq!(of_watcher(&preview), previewed, "{name}");
            assert!(of_watcher(&out).starts_with(&became), "{name}: {out}");

            let open = run_as_told(
                &name,
                &system,
                Scope::Everything,
                &mut real(os, &system, &computer),
            );
            let unsure = watched.is_none().then_some(Item::OsEntry(OsEntry::Watcher));
            assert_eq!(open, Vec::from_iter(unsure), "{name}");
        }
    }
}

#[test]
fn a_watcher_that_stays_is_told_with_what_to_delete() {
    let refused = |parts: Vec<PathBuf>| Computer {
        watcher: Some((path(this()), || {
            EntryRemoval::Failed(anyhow::anyhow!("denied"))
        })),
        watcher_parts: Some(parts),
        ..Computer::new(Some(None), || EntryRemoval::NothingThere)
    };
    let both = || [JOB, KEPT_COPY].map(PathBuf::from).to_vec();
    let start = format!(
        "{WATCHER}: failed: denied. Run this again, or delete what is there of these yourself and \
         then log out: {JOB}, {KEPT_COPY}"
    );
    let links = ", and the links to them in the folders `default.target.wants` and \
                 `graphical-session.target.wants` beside them";
    for (os, parts, line) in [
        (Os::Mac, both(), format!("{start}.\n")),
        (Os::Linux, both(), format!("{start}{links}.\n")),
        (
            Os::Mac,
            Vec::new(),
            format!("{WATCHER}: failed: denied. Run this again.\n"),
        ),
    ] {
        let (exit, _, err) = removed(os, &refused(parts));
        assert_eq!((exit, err), (EXIT_COMMAND_ERROR, line), "{os:?}");
    }
}

#[test]
fn a_build_without_a_watcher_never_names_or_removes_one() {
    for os in SYSTEMS {
        let computer = Computer {
            watcher: Some((None, || panic!("the watcher was asked"))),
            watcher_parts: None,
            ..Computer::new(path(this()), || EntryRemoval::Removed)
        };
        let (exit, out, err) = removed(os, &computer);
        assert_eq!((exit, err.as_str()), (EXIT_OK, ""), "{out}");
        assert!(!out.contains(WATCHER), "{out}");
        let asked = computer.asked.take();
        assert!(asked.iter().all(|(entry, _)| *entry != OsEntry::Watcher));
        let mut preview = Vec::new();
        dry_run(
            Scope::Everything,
            &real(os, &unix_home(), &computer),
            &mut preview,
        );
        assert!(!String::from_utf8(preview).unwrap().contains(WATCHER));
    }
}

#[test]
fn the_preview_tells_an_icon_without_its_entry_as_the_run_does() {
    let there = path(this());
    let nothing = || EntryRemoval::NothingThere;
    let gone = || EntryRemoval::Removed;
    type Case = (
        Option<Option<EntryProgram>>,
        Option<bool>,
        fn() -> EntryRemoval,
        EntrySeen,
        &'static str,
    );
    let cases: [Case; 5] = [
        (there.clone(), Some(true), gone, EntrySeen::Ours, "removed"),
        (there, Some(false), gone, EntrySeen::Ours, "removed"),
        (Some(None), Some(true), nothing, EntrySeen::Ours, "removed"),
        (
            Some(None),
            Some(false),
            nothing,
            EntrySeen::Nothing,
            "nothing there",
        ),
        (
            Some(None),
            None,
            || EntryRemoval::Failed(anyhow::anyhow!("no look")),
            EntrySeen::Unsure,
            "failed: no look.",
        ),
    ];
    for (starts, icon, removal, seen, text) in cases {
        let name = format!("{starts:?}, icon {icon:?}");
        let computer = Computer {
            icon,
            ..Computer::new(starts.clone(), removal)
        };
        let seen_now = os_entries(Os::Linux, &computer);
        assert_eq!(seen_now[2], (OsEntry::Menu, seen.clone()), "{name}");
        let login = match starts {
            Some(None) => EntrySeen::Nothing,
            _ => EntrySeen::Ours,
        };
        assert_eq!(seen_now[1], (OsEntry::Login, login), "{name}");

        let (_, out, _) = removed(Os::Linux, &computer);
        let line = out.lines().last().unwrap();
        let expected = format!("Apps menu entry and icon: {text}");
        assert!(line.starts_with(&expected), "{name}: {line}");
        if seen != EntrySeen::Unsure {
            let system = unix_home();
            let mut real = real(Os::Linux, &system, &computer);
            let open = run_as_told(&name, &system, Scope::Everything, &mut real);
            assert_eq!(open, [], "{name}");
        }
    }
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
            let volumes = volumes_line(os, "not given back: Toolcrab is still running");
            let stays = "not removed: Toolcrab is still running";
            let entries = lines(os, stays, stays);
            assert_eq!(rest, volumes + &entries);
            assert_eq!(out, err);
        }
    }
}

#[test]
fn what_became_of_an_entry_has_its_line_and_its_exit_code() {
    type Case = (fn() -> EntryRemoval, i32, String, String);
    let failed = "failed: cannot remove /e: denied. Run this again, or ";
    let cases: [Case; 5] = [
        (
            || EntryRemoval::Removed,
            EXIT_OK,
            "removed".into(),
            "removed".into(),
        ),
        (
            || EntryRemoval::NothingThere,
            EXIT_OK,
            "nothing there".into(),
            "nothing there".into(),
        ),
        (
            || EntryRemoval::Kept(KeptFor::OtherProgram(other())),
            EXIT_OK,
            starts_other(),
            watches_other(),
        ),
        (
            || EntryRemoval::Kept(KeptFor::NotUnderstood),
            EXIT_COMMAND_ERROR,
            UNTOLD_START.into(),
            UNTOLD_WATCH.into(),
        ),
        (
            || EntryRemoval::Failed(anyhow::anyhow!("denied").context("cannot remove /e")),
            EXIT_COMMAND_ERROR,
            format!("{failed}take Toolcrab out of "),
            format!("{failed}delete what is there of these yourself"),
        ),
    ];
    for (removal, code, text, of_watcher) in cases {
        for os in SYSTEMS {
            let computer = Computer::new(path(this()), removal);
            let (exit, out, err) = removed(os, &computer);
            assert_eq!(exit, code, "{out}");
            let asked: Vec<_> = OsEntry::of(os).iter().map(|one| (*one, this())).collect();
            assert_eq!(computer.asked.take(), asked);
            let told: Vec<&str> = out.lines().skip(2 + usize::from(os != Os::Mac)).collect();
            assert_eq!(told.len(), names(os).len(), "{out}");
            for (line, name) in told.iter().zip(names(os)) {
                let text = if *name == WATCHER { &of_watcher } else { &text };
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
        "Removal watcher: failed: no path. Run this again, or delete what is there of these \
         yourself and then log out: /home/me/jobs/watcher, /home/me/data/removal, and the links to \
         them in the folders `default.target.wants` and `graphical-session.target.wants` beside \
         them.\n\
         Login entry: failed: no path. Run this again, or take Toolcrab out of the programs that \
         start at login yourself.\n\
         Apps menu entry and icon: failed: no path. Run this again, or take Toolcrab out of your \
         apps menu yourself.\n"
    );
}

#[test]
fn a_dry_run_tells_the_entries_and_removes_none() {
    let system = unix_home();
    let checked = "would be checked: what can be removed shows only when it is done";
    let same = |text: &str| (text.to_string(), text.to_string());
    for (starts, (text, of_watcher)) in [
        (path(this()), same("would be removed")),
        (Some(None), same("nothing there")),
        (path(other()), (starts_other(), watches_other())),
        (
            Some(Some(EntryProgram::NotUnderstood)),
            (UNTOLD_START.into(), UNTOLD_WATCH.into()),
        ),
        (None, same(checked)),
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
                     Toolcrab's helper processes: none running\n{}{}",
                    volumes_line(os, "nothing to give back"),
                    lines(os, &text, &of_watcher)
                )
            );
            assert_eq!(computer.asked.take(), []);
        }
    }
}
