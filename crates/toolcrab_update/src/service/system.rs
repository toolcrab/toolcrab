//! What the update worker needs of the world besides HTTP ([`System`]), the saved state file
//! `update.json` and the real [`System`].

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use toolcrab_core::VersionedFile;

use super::Message;
use crate::bundle::{RealTools, Tools};
use crate::release::{Asset, Release};
use crate::version::Version;

/// A file's identity: its content. Two files with the same bytes have the same identity, whatever
/// their name, times and mode.
///
/// Decision record: `docs/adr/0120-appimage-identity-content-hash.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileId {
    pub sha256: [u8; 32],
}

/// What a file's metadata tells about a write to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp {
    /// 0 where the OS has no device and inode numbers to give (Windows).
    pub device: u64,
    pub inode: u64,
    /// In bytes.
    pub len: u64,
    /// `None` where the file system keeps none.
    pub modified: Option<SystemTime>,
    /// The inode change time of Unix, in seconds and nanoseconds; `None` on Windows.
    pub changed: Option<(i64, i64)>,
}

/// The update worker's access to the clock, its files and other programs.
pub trait System: Send {
    /// The wall clock in Unix seconds.
    fn now(&self) -> u64;
    /// The saved state; empty when there is none or it cannot be read.
    fn load(&self) -> Saved;
    /// Saves `saved`; a failure is logged, never fatal.
    fn save(&self, saved: &Saved);
    /// `<cache>/updates`: where downloads that are run (the Windows installer) wait.
    fn updates_dir(&self) -> PathBuf;
    /// Reads the whole file. `None` when `path` is no file, cannot be read or changes meanwhile.
    fn identity(&self, path: &Path) -> Option<FileId>;
    /// Renames `from` to `to` on the same volume, replacing a file at `to`.
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    /// A file can be created in `dir`.
    fn writable(&self, dir: &Path) -> bool;
    /// The macOS tools that unpack and check an app bundle.
    fn tools(&self) -> &dyn Tools;
    /// Starts `program` with `args` so that it outlives this process.
    fn spawn_detached(&self, program: &Path, args: &[OsString]) -> Result<(), String>;
    /// The next message, waiting at most `secs` (`None`: until one comes).
    fn wait(
        &self,
        messages: &Receiver<Message>,
        secs: Option<u64>,
    ) -> Result<Message, RecvTimeoutError>;
}

/// The content of `update.json`. Versions are kept as written; one that does not parse counts
/// as absent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    /// Unix seconds of the last check that ended, failed or not.
    pub last_check: Option<u64>,
    /// The `ETag` of the last release list read.
    pub etag: Option<String>,
    /// The running version when `etag` and `release` were saved.
    pub checked_on: Option<String>,
    /// The release that list offered, with only the file for this install and `SHA256SUMS`.
    pub release: Option<SavedRelease>,
    pub skipped: Option<String>,
    pub snoozed: Option<Snooze>,
    /// The version being installed when the program quit for it.
    pub pending: Option<String>,
    /// The program that saved `pending` moves the installed macOS app aside to
    /// [`hidden`](crate::bundle::hidden). False: a release up to 0.5.0, which uses
    /// [`SHARED_HIDDEN_NAME`](crate::bundle::SHARED_HIDDEN_NAME).
    ///
    /// Decision record: `docs/adr/0119-stranded-app-never-deleted.md`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own_hidden_name: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snooze {
    pub version: String,
    /// Unix seconds.
    pub until: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedRelease {
    pub tag: String,
    pub page_url: String,
    /// Markdown.
    pub notes: String,
    pub assets: Vec<SavedAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedAsset {
    pub name: String,
    /// In bytes.
    pub size: u64,
    pub url: String,
}

impl SavedRelease {
    /// `release` with only the assets named in `keep`.
    pub fn of(release: &Release, keep: &[&str]) -> Self {
        Self {
            tag: release.tag.clone(),
            page_url: release.page_url.clone(),
            notes: release.notes.clone(),
            assets: release
                .assets
                .iter()
                .filter(|asset| keep.contains(&asset.name.as_str()))
                .map(|asset| SavedAsset {
                    name: asset.name.clone(),
                    size: asset.size,
                    url: asset.url.clone(),
                })
                .collect(),
        }
    }

    /// `None` when the tag is not a version.
    pub fn release(&self) -> Option<Release> {
        Some(Release {
            version: Version::parse(&self.tag)?,
            tag: self.tag.clone(),
            page_url: self.page_url.clone(),
            notes: self.notes.clone(),
            published_at: None,
            assets: self
                .assets
                .iter()
                .map(|asset| Asset {
                    name: asset.name.clone(),
                    size: asset.size,
                    url: asset.url.clone(),
                })
                .collect(),
        })
    }
}

const FILE: VersionedFile = VersionedFile {
    version: 1,
    not_this_file: "not an update state file",
    unknown_version: "unknown update state version",
    invalid: "invalid update state",
};

#[derive(Serialize, Deserialize)]
struct SavedFile {
    version: u32,
    #[serde(flatten)]
    saved: Saved,
}

/// Reads `path`: missing is empty; a broken file or one of another version is moved aside
/// ([`VersionedFile`]), logged, and empty.
pub fn load_file(path: &Path) -> Saved {
    match FILE.load(path, |file: SavedFile| Ok(file.saved)) {
        Ok(saved) => saved.unwrap_or_default(),
        Err(error) => {
            log::warn!("update: {error:#}");
            Saved::default()
        }
    }
}

/// Writes `saved` to `path` atomically.
pub fn save_file(path: &Path, saved: &Saved) -> anyhow::Result<()> {
    let file = SavedFile {
        version: FILE.version,
        saved: saved.clone(),
    };
    FILE.save(path, &file)
        .with_context(|| format!("cannot save {}", path.display()))
}

/// The [`System`] of the running program.
pub struct RealSystem {
    state_file: PathBuf,
    updates: PathBuf,
}

impl RealSystem {
    /// State in `<state>/update.json`, downloads in `<cache>/updates/`.
    pub fn new(dirs: &toolcrab_platform::AppDirs) -> Self {
        Self {
            state_file: dirs.state.join("update.json"),
            updates: dirs.cache.join("updates"),
        }
    }
}

impl System for RealSystem {
    fn now(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs())
    }

    fn load(&self) -> Saved {
        load_file(&self.state_file)
    }

    fn save(&self, saved: &Saved) {
        if let Err(error) = save_file(&self.state_file, saved) {
            log::error!("update: {error:#}");
        }
    }

    fn updates_dir(&self) -> PathBuf {
        self.updates.clone()
    }

    fn identity(&self, path: &Path) -> Option<FileId> {
        file_id(path)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }

    fn writable(&self, dir: &Path) -> bool {
        writable(dir)
    }

    fn tools(&self) -> &dyn Tools {
        &RealTools
    }

    fn spawn_detached(&self, program: &Path, args: &[OsString]) -> Result<(), String> {
        let mut command = Command::new(program);
        command.args(args);
        toolcrab_platform::spawn_detached(command).map_err(|error| format!("{error:#}"))
    }

    fn wait(
        &self,
        messages: &Receiver<Message>,
        secs: Option<u64>,
    ) -> Result<Message, RecvTimeoutError> {
        match secs {
            Some(secs) => messages.recv_timeout(Duration::from_secs(secs)),
            None => messages.recv().map_err(|_| RecvTimeoutError::Disconnected),
        }
    }
}

/// The [`FileId`] of the file at `path`; `None` as for [`System::identity`].
pub(super) fn file_id(path: &Path) -> Option<FileId> {
    steady(|| stamp(path), || hash(path).ok())
}

/// What `read` gives, if `stamp` gives the same before and after it.
///
/// Decision record: `docs/adr/0120-appimage-identity-content-hash.md`.
pub(super) fn steady(
    mut stamp: impl FnMut() -> Option<Stamp>,
    read: impl FnOnce() -> Option<FileId>,
) -> Option<FileId> {
    let before = stamp()?;
    let id = read()?;
    (stamp()? == before).then_some(id)
}

/// `None` when `path` is no file.
fn stamp(path: &Path) -> Option<Stamp> {
    let meta = fs::metadata(path).ok().filter(fs::Metadata::is_file)?;
    #[cfg(unix)]
    let (device, inode, changed) = {
        use std::os::unix::fs::MetadataExt;
        (
            meta.dev(),
            meta.ino(),
            Some((meta.ctime(), meta.ctime_nsec())),
        )
    };
    #[cfg(not(unix))]
    let (device, inode, changed) = (0, 0, None);
    Some(Stamp {
        device,
        inode,
        len: meta.len(),
        modified: meta.modified().ok(),
        changed,
    })
}

struct Hashing(Sha256);

impl io::Write for Hashing {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn hash(path: &Path) -> io::Result<FileId> {
    let mut hashing = Hashing(Sha256::new());
    io::copy(&mut fs::File::open(path)?, &mut hashing)?;
    Ok(FileId {
        sha256: hashing.0.finalize().into(),
    })
}

/// A probe file can be created in `dir` and removed again.
pub fn writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".toolcrab-write-probe-{}", std::process::id()));
    let made = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .is_ok();
    made && fs::remove_file(&probe).is_ok()
}
