//! Reads the [`Facts`] about the installed app. [`save`] writes down what the app is while it
//! exists; [`read_facts`] looks for that app later, when it may be gone.
//!
//! Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use super::{Facts, Lookup, Place, Presence, Volume};
use crate::owner_only::write_atomically;

/// The file in the removal folder that [`save`] writes.
pub const IDENTITY_FILE: &str = "installed-app.json";

const FORMAT: u32 = 1;

/// What identifies the installed app after it left its path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Identity {
    format: u32,
    /// What the person installed and removes: the `.app` folder on macOS.
    app: PathBuf,
    /// The program file: `app` itself or a file inside it.
    program: PathBuf,
    /// The inode of `app`.
    inode: u64,
    /// As in [`FileId::created`].
    created: Option<SystemTime>,
    volume: SavedVolume,
    /// The system's own reference to `app`; `None` on a system that has none.
    bookmark: Option<Vec<u8>>,
}

/// The volume that holds the app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SavedVolume {
    pub mount_point: PathBuf,
    /// `None` when the file system has none.
    pub uuid: Option<String>,
}

/// One file of this computer until the next restart: a device number may change then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileId {
    pub device: u64,
    pub inode: u64,
    /// The creation time, on a system that gives the inode of a deleted file to a new one. `None`
    /// on other systems, and when the file system has none.
    pub created: Option<SystemTime>,
}

/// The calls to the OS. In each answer "nothing" means that the system said so; every other
/// failure is `Unreadable`.
pub(crate) trait System {
    fn presence(&self, path: &Path) -> Presence;

    fn file_id(&self, path: &Path) -> Lookup<FileId>;

    /// The volume that `path` is on.
    fn volume_of(&self, path: &Path) -> Result<SavedVolume>;

    /// The device number that `volume` has now; `Nothing` when it is not mounted at its place.
    fn device(&self, volume: &SavedVolume) -> Lookup<u64>;

    /// A reference to `path` for [`System::resolve`]; `None` when this system has none.
    fn bookmark(&self, path: &Path) -> Result<Option<Vec<u8>>>;

    /// Where the item of `bookmark` is now. It may be another item that took the old path.
    fn resolve(&self, bookmark: &[u8]) -> Lookup<PathBuf>;

    /// Where the file with this id is now. `app` is the path that it had, for a system that must
    /// search.
    fn path_of(&self, id: FileId, app: &Path) -> Lookup<PathBuf>;

    /// Whether `path` is in a Trash of any volume, at any depth; `None` when it cannot be told.
    fn in_trash(&self, path: &Path) -> Option<bool>;

    /// A file directly in `folder`, or a link there to a file, with a `wanted` name. `Nothing`
    /// also when there is no such folder.
    fn file_in(&self, folder: &Path, wanted: &dyn Fn(&OsStr) -> bool) -> Lookup<PathBuf>;
}

fn this_system() -> Result<Box<dyn System>> {
    #[cfg(target_os = "macos")]
    return Ok(Box::new(crate::macos::removal_facts::MacOs));

    #[cfg(target_os = "linux")]
    return Ok(Box::new(crate::linux::removal_facts::Linux::new(|name| {
        std::env::var(name).ok()
    })?));

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    Err(crate::Unsupported("the removal watcher").into())
}

/// Whether anything is at `path`, or at the target of a link there.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn presence(path: &Path) -> Presence {
    match fs::metadata(path) {
        Ok(_) => Presence::Present,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Presence::Missing,
        Err(_) => Presence::Unreadable,
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn file_id(path: &Path) -> Lookup<FileId> {
    use std::os::unix::fs::MetadataExt;

    match fs::metadata(path) {
        Ok(meta) => Lookup::Found(FileId {
            device: meta.dev(),
            inode: meta.ino(),
            created: meta.created().ok().filter(|_| cfg!(target_os = "linux")),
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Lookup::Nothing,
        Err(_) => Lookup::Unreadable,
    }
}

/// The answer of [`System::file_in`].
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn file_in(folder: &Path, wanted: &dyn Fn(&OsStr) -> bool) -> Lookup<PathBuf> {
    use std::io::ErrorKind;

    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Lookup::Nothing;
        }
        Err(_) => return Lookup::Unreadable,
    };
    first_found(entries.map(|entry| match entry {
        Ok(entry) if wanted(&entry.file_name()) => match fs::metadata(entry.path()) {
            Ok(meta) if meta.is_file() => Lookup::Found(entry.path()),
            Ok(_) => Lookup::Nothing,
            Err(error) if error.kind() == ErrorKind::NotFound => Lookup::Nothing,
            Err(_) => Lookup::Unreadable,
        },
        Ok(_) => Lookup::Nothing,
        Err(_) => Lookup::Unreadable,
    }))
}

/// The answer of [`System::device`], from the calls that give the mount point and the UUID of the
/// volume that a path is on.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn device_now(
    volume: &SavedVolume,
    mount_point: impl Fn(&Path) -> std::io::Result<PathBuf>,
    uuid: impl Fn(&Path) -> Result<Option<String>>,
) -> Lookup<u64> {
    match mount_point(&volume.mount_point) {
        Ok(now) if now == volume.mount_point => {}
        Ok(_) => return Lookup::Nothing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Lookup::Nothing,
        Err(_) => return Lookup::Unreadable,
    }
    match uuid(&volume.mount_point) {
        Ok(now) if now == volume.uuid => {}
        Ok(Some(_)) if volume.uuid.is_some() => return Lookup::Nothing,
        _ => return Lookup::Unreadable,
    }
    match file_id(&volume.mount_point) {
        Lookup::Found(id) => Lookup::Found(id.device),
        Lookup::Nothing => Lookup::Nothing,
        Lookup::Unreadable => Lookup::Unreadable,
    }
}

/// Writes the identity of the installed app to [`IDENTITY_FILE`] in `folder`, in place of an older
/// one. Call it at each start of the app and after each update: every new copy of the app is
/// another file.
///
/// `app` is what the person removes (the `.app` folder on macOS), `program` is the program file:
/// `app` itself or a file inside it. `folder` is the removal folder, which also holds the kept
/// copy. An error leaves the older file as it was; an app inside `folder` is an error.
pub fn save(folder: &Path, app: &Path, program: &Path) -> Result<()> {
    save_with(&*this_system()?, folder, app, program)
}

fn save_with(system: &dyn System, folder: &Path, app: &Path, program: &Path) -> Result<()> {
    ensure!(
        app.is_absolute() && program.starts_with(app),
        "the program is not inside the app"
    );
    ensure!(!is_inside(folder, app), "this is the kept copy");
    ensure!(
        system.presence(program) == Presence::Present,
        "the program is not at its path"
    );
    let Lookup::Found(id) = system.file_id(app) else {
        bail!("cannot read the file id of the app");
    };
    let identity = Identity {
        format: FORMAT,
        app: app.to_path_buf(),
        program: program.to_path_buf(),
        inode: id.inode,
        created: id.created,
        volume: system.volume_of(app)?,
        bookmark: system.bookmark(app)?,
    };
    write_atomically(&folder.join(IDENTITY_FILE), &serde_json::to_vec(&identity)?)
}

fn load(folder: &Path) -> Result<Identity> {
    #[derive(Deserialize)]
    struct Header {
        format: u32,
    }

    let bytes = fs::read(folder.join(IDENTITY_FILE)).context("cannot read the saved app")?;
    let header: Header = serde_json::from_slice(&bytes).context("the saved app is damaged")?;
    ensure!(
        header.format == FORMAT,
        "the saved app has the unknown format {}",
        header.format
    );
    serde_json::from_slice(&bytes).context("the saved app is damaged")
}

/// The program file of the app that [`save`] wrote to `folder`: as it was then, so it may be gone
/// now. An error when the saved file is missing, cannot be read, is damaged or has another format.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
pub fn saved_program(folder: &Path) -> Result<PathBuf> {
    load(folder).map(|identity| identity.program)
}

/// The lines that [`warn`] logged in this process.
static WARNED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Logs `error` as a warning, each text once per process.
pub(super) fn warn(error: &anyhow::Error) {
    warn_once(&WARNED, error, |line| log::warn!("{line}"));
}

fn warn_once(warned: &Mutex<BTreeSet<String>>, error: &anyhow::Error, log: impl FnOnce(&str)) {
    let line = format!("removal: {error:#}");
    let mut warned = warned.lock().unwrap_or_else(PoisonError::into_inner);
    if !warned.contains(&line) {
        log(&line);
        warned.insert(line);
    }
}

/// Reads the facts about the app that [`save`] wrote to `folder`.
///
/// - `known_places`: the paths where an app is normally installed, such as
///   `/Applications/Toolcrab.app`.
/// - `stranded_at`: looks for the copy that an update moved aside from the given app path. It is
///   asked for the installed path and for each known place.
///
/// For an AppImage, another Toolcrab AppImage in its folder counts as an app at a known place.
///
/// Nothing inside `folder` is ever reported. When the program is at its path, nothing else is
/// searched and the searches are `Unreadable`. When the saved file cannot be used, every fact is
/// `Unreadable`.
pub fn read_facts(
    folder: &Path,
    known_places: &[PathBuf],
    stranded_at: &dyn Fn(&Path) -> Lookup<PathBuf>,
) -> Facts {
    match this_system() {
        Ok(system) => read_facts_with(&*system, folder, known_places, stranded_at),
        Err(error) => {
            warn(&error);
            unknown()
        }
    }
}

fn unknown() -> Facts {
    Facts {
        program: Presence::Unreadable,
        same_file: Lookup::Unreadable,
        app_at_known_place: Lookup::Unreadable,
        stranded: Lookup::Unreadable,
        volume: Volume::Unreadable,
    }
}

fn read_facts_with(
    system: &dyn System,
    folder: &Path,
    known_places: &[PathBuf],
    stranded_at: &dyn Fn(&Path) -> Lookup<PathBuf>,
) -> Facts {
    let identity = match load(folder) {
        Ok(identity) => identity,
        Err(error) => {
            warn(&error);
            return unknown();
        }
    };
    let program = system.presence(&identity.program);
    if program == Presence::Present {
        return Facts {
            program,
            volume: Volume::Mounted,
            ..unknown()
        };
    }
    let device = system.device(&identity.volume);
    let places = || {
        let known = known_places.iter().map(PathBuf::as_path);
        known.filter(|place| !is_inside(folder, place))
    };
    Facts {
        program,
        same_file: match device {
            Lookup::Found(device) => same_file(system, folder, &identity, device),
            Lookup::Nothing | Lookup::Unreadable => Lookup::Unreadable,
        },
        app_at_known_place: first_found(
            places()
                .map(|place| app_at(system, place, &identity))
                .chain(std::iter::once_with(|| {
                    outside(folder, appimage_beside(system, known_places, &identity))
                })),
        ),
        stranded: first_found(
            std::iter::once(identity.app.as_path())
                .chain(places())
                .map(|place| outside(folder, stranded_at(place))),
        ),
        volume: match device {
            Lookup::Found(_) => Volume::Mounted,
            Lookup::Nothing => Volume::Away,
            Lookup::Unreadable => Volume::Unreadable,
        },
    }
}

/// Looks for the app itself, first by its bookmark, then by its file id. A path counts only when
/// the file there still has the saved id.
fn same_file(
    system: &dyn System,
    folder: &Path,
    identity: &Identity,
    device: u64,
) -> Lookup<Place> {
    let id = FileId {
        device,
        inode: identity.inode,
        created: identity.created,
    };
    let place = |found: Lookup<PathBuf>| {
        let path = match outside(folder, found) {
            Lookup::Found(path) => path,
            Lookup::Nothing => return Lookup::Nothing,
            Lookup::Unreadable => return Lookup::Unreadable,
        };
        match system.file_id(&path) {
            Lookup::Found(now) if now == id => match system.in_trash(&path) {
                Some(true) => Lookup::Found(Place::Trash),
                Some(false) => Lookup::Found(Place::At(path)),
                None => Lookup::Unreadable,
            },
            Lookup::Found(_) | Lookup::Nothing => Lookup::Nothing,
            Lookup::Unreadable => Lookup::Unreadable,
        }
    };
    let by_bookmark = || match &identity.bookmark {
        Some(bookmark) => place(system.resolve(bookmark)),
        None => Lookup::Nothing,
    };
    let searches: [&dyn Fn() -> Lookup<Place>; 2] =
        [&by_bookmark, &|| place(system.path_of(id, &identity.app))];
    first_found(searches.into_iter().map(|search| search()))
}

/// The app at `place`, when it has the program file that the installed app had.
fn app_at(system: &dyn System, place: &Path, identity: &Identity) -> Lookup<PathBuf> {
    let program = match identity.program.strip_prefix(&identity.app) {
        Ok(inner) if !inner.as_os_str().is_empty() => place.join(inner),
        _ => place.to_path_buf(),
    };
    match system.presence(&program) {
        Presence::Present => Lookup::Found(place.to_path_buf()),
        Presence::Missing => Lookup::Nothing,
        Presence::Unreadable => Lookup::Unreadable,
    }
}

/// Another Toolcrab AppImage in the folder of the saved app. `Nothing` for an app that is a folder
/// or was at one of `known_places`: that one was no AppImage.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
fn appimage_beside(
    system: &dyn System,
    known_places: &[PathBuf],
    identity: &Identity,
) -> Lookup<PathBuf> {
    let app = &identity.app;
    if identity.program != *app || known_places.contains(app) {
        return Lookup::Nothing;
    }
    let Some(folder) = app.parent() else {
        return Lookup::Nothing;
    };
    system.file_in(folder, &|name| {
        app.file_name() != Some(name) && is_appimage_name(name)
    })
}

/// Whether `name` is `Toolcrab.AppImage` or that with more after the word `Toolcrab`, as in the
/// release name `Toolcrab-<version>-linux-<arch>.AppImage`. Upper and lower case count.
fn is_appimage_name(name: &OsStr) -> bool {
    name.to_str()
        .and_then(|name| name.strip_prefix("Toolcrab")?.strip_suffix(".AppImage"))
        .is_some_and(|rest| !rest.starts_with(char::is_alphanumeric))
}

/// The first result that was found, without the searches after it. `Nothing` only when every
/// search was complete.
pub(crate) fn first_found<T>(searches: impl Iterator<Item = Lookup<T>>) -> Lookup<T> {
    let mut result = Lookup::Nothing;
    for search in searches {
        match search {
            Lookup::Found(_) => return search,
            Lookup::Unreadable => result = Lookup::Unreadable,
            Lookup::Nothing => {}
        }
    }
    result
}

/// `found`, or `Nothing` when it is inside `folder`.
fn outside(folder: &Path, found: Lookup<PathBuf>) -> Lookup<PathBuf> {
    match found {
        Lookup::Found(path) if is_inside(folder, &path) => Lookup::Nothing,
        found => found,
    }
}

/// `path` is `folder` or inside it, also through a link.
fn is_inside(folder: &Path, path: &Path) -> bool {
    let real = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    path.starts_with(folder) || real(path).starts_with(real(folder))
}

#[cfg(all(test, unix))]
#[path = "reader_tests.rs"]
mod tests;
