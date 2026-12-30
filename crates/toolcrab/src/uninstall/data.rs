//! Toolcrab's own folders, and in them the files it downloaded.

use std::fs::{Metadata, symlink_metadata};
use std::io;
use std::path::{Path, PathBuf};

use toolcrab_platform::AppDirs;

/// A folder of Toolcrab's that exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub path: PathBuf,
    /// The folder, or one of Toolcrab's folders that it is in, is a link to another place.
    pub is_link: bool,
    /// How long all files in it are together, in bytes; a link in it counts nothing. `None` for a
    /// link, when a part cannot be read, and for every folder of [`OwnData::own`].
    pub bytes: Option<u64>,
}

impl Folder {
    /// Whether this one of [`OwnData::downloads`] is for the updates, else it is for the models.
    pub fn holds_updates(&self) -> bool {
        self.path.ends_with("updates")
    }
}

/// The downloaded files that an uninstall deletes.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Downloads {
    /// How long they are together; `None` when that is not known.
    pub bytes: Option<u64>,
}

/// The folders that Toolcrab keeps its files in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnData {
    /// All but the runtime folder. A folder inside another one of these is left out.
    pub own: Vec<Folder>,
    /// What can be downloaded again: the models, then the updates. Each is inside one of `own`.
    pub downloads: Vec<Folder>,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl OwnData {
    /// `None` when all downloads are empty or behind a link.
    pub fn to_delete(&self) -> Option<Downloads> {
        let mut sizes = self
            .downloads
            .iter()
            .filter(|folder| !folder.is_link && folder.bytes != Some(0))
            .map(|folder| folder.bytes)
            .peekable();
        sizes.peek()?;
        Some(Downloads { bytes: sizes.sum() })
    }
}

/// What exists of `dirs`; an error when one of its folders has no absolute path. A folder that cannot
/// be looked at counts as there. Changes nothing. Blocking.
///
/// Decision record: `docs/adr/0142-uninstall-deletes-downloads-keeps-content.md`.
pub fn own_data(dirs: &AppDirs) -> anyhow::Result<OwnData> {
    let all = [&dirs.config, &dirs.data, &dirs.state, &dirs.cache];
    if let Some(relative) = all.iter().find(|dir| !dir.is_absolute()) {
        anyhow::bail!("{} is not an absolute path", relative.display());
    }
    let mut own: Vec<Folder> = Vec::new();
    for (at, dir) in all.iter().enumerate() {
        let inside_other = all
            .iter()
            .any(|other| dir != other && dir.starts_with(other));
        if !inside_other && !all[..at].contains(dir) {
            own.extend(folder(dir, &all));
        }
    }
    let downloads = [dirs.data.join("models"), dirs.cache.join("updates")];
    let downloads = downloads.iter().filter_map(|path| {
        let found = folder(path, &all)?;
        let bytes = if found.is_link { None } else { size(path).ok() };
        Some(Folder { bytes, ..found })
    });
    Ok(OwnData {
        own,
        downloads: downloads.collect(),
    })
}

/// The folder at `path`, its size not counted; `None` when there is no folder and no link.
fn folder(path: &Path, own: &[&PathBuf]) -> Option<Folder> {
    match symlink_metadata(path) {
        Ok(found) if !found.is_dir() && !found.is_symlink() => return None,
        Err(error) if is_missing(&error) => return None,
        Ok(_) | Err(_) => {}
    }
    let is_link = |path: &Path| symlink_metadata(path).is_ok_and(|found| found.is_symlink());
    Some(Folder {
        path: path.to_owned(),
        is_link: is_link(path) || own.iter().any(|dir| path.starts_with(dir) && is_link(dir)),
        bytes: None,
    })
}

fn is_missing(error: &io::Error) -> bool {
    use io::ErrorKind::{NotADirectory, NotFound};
    matches!(error.kind(), NotFound | NotADirectory)
}

/// How long all files in `folder` are together. Follows no link in it.
fn size(folder: &Path) -> io::Result<u64> {
    let mut bytes = 0;
    let mut folders = vec![folder.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder)? {
            let entry = entry?;
            let found: Metadata = entry.metadata()?;
            if found.is_dir() {
                folders.push(entry.path());
            } else if found.is_file() {
                bytes += found.len();
            }
        }
    }
    Ok(bytes)
}
