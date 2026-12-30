//! The watcher's trigger and its kept copy: a job of the system that starts the copy when the
//! installed app goes away and at each login. What every OS shares is here; the calls that differ
//! are behind [`WatcherSystem`]. Every function blocks on the disk and on the system's tools.
//!
//! Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.

use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use super::reader;
use crate::login_item::{read_entry, remove_entry, write_entry};
use crate::os_entry::{self, EntryProgram, EntryRemoval};
use crate::plist::{array_string, document, xml_text};
use crate::{RunningBundle, Support, own_program};

#[cfg(target_os = "linux")]
pub use crate::linux::removal_units::Systemd;
#[cfg(target_os = "macos")]
pub use crate::macos::removal_job::Launchd;

/// The name of the job on macOS, and of its file.
pub const WATCHER_ID: &str = "org.toolcrab.Toolcrab.removal";

/// The name of the units on Linux, without the ending.
const WATCHER_UNIT: &str = "toolcrab-removal";

/// The program's name in the kept copy of an app that is one file.
const KEPT_PROGRAM: &str = "toolcrab";

/// What the names of everything in the kept folder that is made here start with.
const KEPT_PREFIX: &str = "Toolcrab-";

/// A copy being made, and a replaced one being deleted: never started.
const NEW_COPY: &str = "Toolcrab-new";
const OLD_COPY: &str = "Toolcrab-old";

/// The installed app that is watched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledApp {
    /// What a person removes: the `….app` folder on macOS, the program or AppImage file on Linux.
    pub place: PathBuf,
    /// The program file: `place` itself or a file inside it.
    pub program: PathBuf,
    pub version: String,
}

/// The running app, of `version`, when it may have a watcher: a release build, on macOS in an app
/// bundle that is neither on a read-only volume nor translocated, on Linux at a path that starts
/// it again. `None` otherwise, in the kept copy, in test builds, and on other systems.
pub fn installed_app(version: &str) -> Option<InstalledApp> {
    let program = crate::lasting_program().ok()?;
    let support = crate::login_item::support();
    let development = cfg!(debug_assertions);
    if cfg!(target_os = "linux") {
        let mount = own_program::appdir();
        let kept = kept_folder(&crate::app_dirs().ok()?.data);
        let lasting = lasts(&program, mount.as_deref(), &kept, Path::is_file);
        return watchable_file(program, version, support, development, lasting);
    }
    watchable(
        crate::running_bundle()?,
        program,
        version,
        support,
        development,
    )
}

/// Whether `program` is a file that stays when the app ends: not in the `mount` of an AppImage
/// whose file is gone, and not in the `kept` folder.
fn lasts(
    program: &Path,
    mount: Option<&Path>,
    kept: &Path,
    is_file: impl Fn(&Path) -> bool,
) -> bool {
    is_file(program) && !own_program::in_lost_appimage(program, mount) && !program.starts_with(kept)
}

fn watchable_file(
    program: PathBuf,
    version: &str,
    support: Support,
    development: bool,
    lasting: bool,
) -> Option<InstalledApp> {
    (support.usable() && !development && lasting).then(|| InstalledApp {
        place: program.clone(),
        program,
        version: version.to_string(),
    })
}

fn watchable(
    running: RunningBundle,
    program: PathBuf,
    version: &str,
    support: Support,
    development: bool,
) -> Option<InstalledApp> {
    let installed = !running.translocated && !running.read_only_volume;
    (support.usable() && !development && installed).then(|| InstalledApp {
        place: running.path,
        program,
        version: version.to_string(),
    })
}

/// Where the watcher is on the disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatcherPlaces {
    /// The files that describe the job to the system. They are removed in this order: after a
    /// failure, those that are left must still start the watcher at login.
    pub job_files: Vec<PathBuf>,
    /// The folder of the kept copy. Removing the watcher deletes it with all it holds.
    pub kept_folder: PathBuf,
}

impl WatcherPlaces {
    /// The macOS places, for the home folder and Toolcrab's data folder.
    pub fn macos(home: &Path, data: &Path) -> Self {
        Self {
            job_files: vec![
                home.join("Library/LaunchAgents")
                    .join(format!("{WATCHER_ID}.plist")),
            ],
            kept_folder: kept_folder(data),
        }
    }

    /// The Linux places, for the config home (`$XDG_CONFIG_HOME`) and Toolcrab's data folder.
    pub fn linux(config_home: &Path, data: &Path) -> Self {
        let units = config_home.join("systemd/user");
        Self {
            job_files: ["path", "service"]
                .map(|kind| units.join(format!("{WATCHER_UNIT}.{kind}")))
                .into(),
            kept_folder: kept_folder(data),
        }
    }
}

fn kept_folder(data: &Path) -> PathBuf {
    data.join("removal")
}

/// The calls that differ by OS, for the one job that `job_files` ([`WatcherPlaces`]) describe.
pub trait WatcherSystem {
    /// Whether this session has the service that holds such jobs.
    fn is_available(&self) -> bool;

    /// The text of `job_file`, one of the job's files. The job starts `kept` with `args` at login
    /// and when `app` changes; the system may leave out a start while the program is there. An
    /// error for a path that cannot be written there.
    fn job_text(
        &self,
        job_file: &Path,
        kept: &Path,
        args: &[&str],
        app: &InstalledApp,
    ) -> Result<String>;

    /// Copies the app at `from`, whole, to `to`, where nothing is yet. After an error a part of
    /// the copy may be there.
    fn copy_app(&self, from: &Path, to: &Path) -> Result<()>;

    /// Whether the system holds the whole job now, for this session and the next login.
    fn is_loaded(&self, job_files: &[PathBuf]) -> Result<bool>;

    /// Whether [`WatcherSystem::unload`] has anything to take out, be it a part of the job.
    /// `job_files` themselves do not count. An error when the system is there and does not answer.
    fn is_any_part_left(&self, job_files: &[PathBuf]) -> Result<bool>;

    /// Gives the job to the system, which starts it once, as after a change.
    fn load(&self, job_files: &[PathBuf]) -> Result<()>;

    /// Takes the job from the system and ends its process. A success when the system does not hold
    /// it. The files may be there or not.
    fn unload(&self, job_files: &[PathBuf]) -> Result<()>;

    /// As [`WatcherSystem::unload`], from the job's own process, when the files are gone. It may
    /// end the process or let it run on.
    fn unload_own(&self, job_files: &[PathBuf]) -> Result<()>;
}

/// What [`install_or_renew`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// This copy of Toolcrab or this session gets no watcher. Another copy's was not touched.
    NotHere,
    /// There was no job file.
    Install,
    /// The watcher was for another place or version, or was not whole.
    Renew,
    /// It was as wanted.
    Leave,
}

/// The watcher as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Found {
    /// The text of each job file; `None` when there is no file.
    jobs: Vec<Option<String>>,
    /// The program that the wanted job starts is there.
    kept: bool,
    loaded: bool,
}

/// The action for the job files' texts `wanted`; `None`: no watcher here.
fn decide(wanted: Option<&[String]>, found: &Found) -> Action {
    let Some(wanted) = wanted else {
        return Action::NotHere;
    };
    let same = wanted
        .iter()
        .map(Some)
        .eq(found.jobs.iter().map(Option::as_ref));
    if found.jobs.iter().all(Option::is_none) {
        Action::Install
    } else if same && found.kept && found.loaded {
        Action::Leave
    } else {
        Action::Renew
    }
}

/// Brings the watcher in line with `app` ([`installed_app`]), whose kept copy is started with
/// `args`. For each start of the app: when all is as wanted, nothing is written. After an error the
/// next call goes on; until the new copy is whole, the watcher that was there still works.
pub fn install_or_renew(
    app: Option<&InstalledApp>,
    args: &[&str],
    places: &WatcherPlaces,
    system: &impl WatcherSystem,
) -> Result<Action> {
    let Some(app) = app.filter(|_| system.is_available()) else {
        return Ok(Action::NotHere);
    };
    let inside = app.program.strip_prefix(&app.place).with_context(|| {
        format!(
            "{} is not in {}",
            app.program.display(),
            app.place.display()
        )
    })?;
    let one_file = inside.as_os_str().is_empty();
    let inside = if one_file {
        Path::new(KEPT_PROGRAM)
    } else {
        inside
    };
    let kept = places.kept_folder.join(kept_name(&app.version)?);
    let program = kept.join(inside);
    let files = &places.job_files;
    let jobs = files
        .iter()
        .map(|file| system.job_text(file, &program, args, app))
        .collect::<Result<Vec<_>>>()?;
    let found = Found {
        jobs: files
            .iter()
            .map(|file| read_entry(file, str::to_owned))
            .collect::<Result<_>>()?,
        kept: program.is_file(),
        loaded: system.is_loaded(files)?,
    };
    let action = decide(Some(&jobs), &found);
    if action != Action::Leave {
        let new = new_copy(app, inside, one_file, &places.kept_folder, system)?;
        system.unload(files)?;
        replace(&new, &kept, &places.kept_folder.join(OLD_COPY))?;
        for (file, job) in files.iter().zip(&jobs) {
            write_entry(file, job)?;
        }
        system.load(files)?;
    }
    if let Err(error) = remove_other_copies(&places.kept_folder, &kept) {
        log::warn!("removal watcher: an old kept copy stays: {error:#}");
    }
    Ok(action)
}

/// The program that the watcher in `places` watches; `None` when no part of a watcher is there. It
/// is `asking`, the program of the copy of Toolcrab that asks, when the watcher is for any copy to
/// remove: the saved app cannot be used, or only [`WatcherSystem::is_any_part_left`] finds a part.
/// `system` is asked only without a job file and a kept folder. An error when it cannot be told
/// whether a part is there.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
pub fn watched_program(
    places: &WatcherPlaces,
    system: &impl WatcherSystem,
    asking: &Path,
) -> Result<Option<EntryProgram>> {
    for part in places.job_files.iter().chain([&places.kept_folder]) {
        if is_there(part)? {
            let program = reader::saved_program(&places.kept_folder).unwrap_or_else(|error| {
                reader::warn(&error);
                asking.to_path_buf()
            });
            return Ok(Some(EntryProgram::Path(program)));
        }
    }
    let left = system.is_any_part_left(&places.job_files)?;
    Ok(left.then(|| EntryProgram::Path(asking.to_path_buf())))
}

/// Whether anything is at `path`; a link counts, also a broken one.
pub(crate) fn is_there(path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// [`remove_from_outside`], when the watcher is for the copy of Toolcrab at `asking` to remove
/// ([`crate::kept_for`] with [`watched_program`]). The watcher of another copy that exists stays
/// as it is, and the system is not called.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
pub fn remove_own(
    places: &WatcherPlaces,
    system: &impl WatcherSystem,
    asking: &Path,
) -> EntryRemoval {
    let watched = watched_program(places, system, asking);
    os_entry::remove_own(watched, asking, || remove_from_outside(places, system))
}

/// Removes the watcher from another process than its own: the app, or `toolcrab uninstall`. Every
/// part is tried; the error is the first one. Nothing there is a success.
pub fn remove_from_outside(places: &WatcherPlaces, system: &impl WatcherSystem) -> Result<()> {
    let files = &places.job_files;
    let mut results = vec![system.unload(files)];
    results.extend(files.iter().map(|file| remove_entry(file)));
    results.push(remove_folder(&places.kept_folder));
    results.into_iter().collect()
}

/// Deletes the watcher's files from its own process, which runs on: the system still holds the job,
/// but does not start it at the next login. Call [`remove_from_inside`] at the end. When a job file
/// cannot be deleted, that is the error, and the watcher stays for the next login. A kept copy that
/// cannot be deleted is only logged. Nothing there is a success.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
pub fn delete_from_inside(places: &WatcherPlaces) -> Result<()> {
    for file in &places.job_files {
        remove_entry(file)?;
    }
    if let Err(error) = remove_folder(&places.kept_folder) {
        log::warn!("removal watcher: the kept copy stays: {error:#}");
    }
    Ok(())
}

/// Removes the watcher from its own process, as the last thing that process does: it may end
/// inside this call. If it returns, also with an error, the process must end at once with the exit
/// code 0. An error of [`delete_from_inside`], which goes first, leaves the job in the system.
pub fn remove_from_inside(places: &WatcherPlaces, system: &impl WatcherSystem) -> Result<()> {
    delete_from_inside(places)?;
    system.unload_own(&places.job_files)
}

/// The kept copy's folder name for `version`; it never ends in `.app`.
fn kept_name(version: &str) -> Result<String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+');
    if version.is_empty() || !version.chars().all(plain) {
        bail!("{version:?} is not a version");
    }
    Ok(format!("{KEPT_PREFIX}{version}-kept"))
}

/// A whole new copy of `app` in `folder`, under a name that is never started. `inside` is the
/// program's path in it. An app that is `one_file` is copied to that path.
fn new_copy(
    app: &InstalledApp,
    inside: &Path,
    one_file: bool,
    folder: &Path,
    system: &impl WatcherSystem,
) -> Result<PathBuf> {
    crate::owner_only::create_dirs(folder)
        .with_context(|| format!("cannot create {}", folder.display()))?;
    let new = folder.join(NEW_COPY);
    remove_folder(&new)?;
    let to = if one_file {
        crate::owner_only::create_dirs(&new)
            .with_context(|| format!("cannot create {}", new.display()))?;
        new.join(inside)
    } else {
        new.clone()
    };
    let copied = system.copy_app(&app.place, &to).and_then(|()| {
        if !new.join(inside).is_file() {
            bail!("the copy of {} has no program", app.place.display());
        }
        Ok(())
    });
    if let Err(error) = copied {
        let _ = remove_folder(&new);
        return Err(error);
    }
    Ok(new)
}

/// Puts the folder `new` at `kept`. What was there goes through `old`, so `kept` is never a part of
/// a copy.
fn replace(new: &Path, kept: &Path, old: &Path) -> Result<()> {
    remove_folder(old)?;
    match std::fs::rename(kept, old) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            return Err(error).with_context(|| format!("cannot move {}", kept.display()));
        }
        _ => {}
    }
    std::fs::rename(new, kept).with_context(|| format!("cannot create {}", kept.display()))
}

/// Deletes every copy in `folder` but `current`; files of others there stay.
fn remove_other_copies(folder: &Path, current: &Path) -> Result<()> {
    let entries =
        std::fs::read_dir(folder).with_context(|| format!("cannot read {}", folder.display()))?;
    for entry in entries {
        let entry = entry?;
        let ours = entry.file_name().to_string_lossy().starts_with(KEPT_PREFIX);
        if ours && entry.path() != current {
            remove_folder(&entry.path())?;
        }
    }
    Ok(())
}

/// Deletes the folder `path` with all it holds; none there is no error.
fn remove_folder(path: &Path) -> Result<()> {
    match std::fs::remove_dir_all(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            Err(error).with_context(|| format!("cannot remove {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// The LaunchAgent `label` that starts `program` with `args` at login and when one of `watched`
/// changes. An error for a path that is not Unicode and for a text that XML cannot hold
/// (most control characters).
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
pub fn launch_agent(
    label: &str,
    program: &Path,
    args: &[&str],
    watched: &[&Path],
) -> Result<String> {
    let arguments = std::iter::once(path_text(program))
        .chain(args.iter().map(|arg| Ok(*arg)))
        .map(|text| array_string(text?))
        .collect::<Result<String>>()?;
    let watched = watched
        .iter()
        .map(|path| array_string(path_text(path)?))
        .collect::<Result<String>>()?;
    let label = xml_text(label)?;
    Ok(document(&format!(
        "\t<key>Label</key>\n\
         \t<string>{label}</string>\n\
         \t<key>ProgramArguments</key>\n\
         \t<array>\n\
         {arguments}\
         \t</array>\n\
         \t<key>RunAtLoad</key>\n\
         \t<true/>\n\
         \t<key>WatchPaths</key>\n\
         \t<array>\n\
         {watched}\
         \t</array>\n"
    )))
}

fn path_text(path: &Path) -> Result<&str> {
    path.to_str()
        .with_context(|| format!("the path {} is not Unicode", path.display()))
}

#[cfg(test)]
pub(crate) mod tests;
