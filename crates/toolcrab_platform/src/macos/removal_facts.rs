//! The macOS calls that find the installed app after it left its path: bookmarks, file ids, the
//! Trash and volumes. None of them lists a Trash.
//!
//! Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.

use std::ffi::{CStr, CString, OsStr};
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::ptr::{NonNull, null_mut};

use anyhow::{Context, Result, anyhow};
use objc2::rc::{Retained, autoreleasepool};
use objc2_foundation::{
    NSCocoaErrorDomain, NSData, NSError, NSFileManager, NSFileNoSuchFileError,
    NSFileReadNoSuchFileError, NSSearchPathDirectory, NSSearchPathDomainMask, NSString, NSURL,
    NSURLBookmarkCreationOptions, NSURLBookmarkResolutionOptions, NSURLRelationship,
    NSURLVolumeUUIDStringKey,
};

use crate::removal_watch::reader::{self, FileId, SavedVolume, System};
use crate::removal_watch::{Lookup, Presence};

pub(crate) struct MacOs;

impl System for MacOs {
    fn presence(&self, path: &Path) -> Presence {
        reader::presence(path)
    }

    fn file_id(&self, path: &Path) -> Lookup<FileId> {
        reader::file_id(path)
    }

    fn volume_of(&self, path: &Path) -> Result<SavedVolume> {
        let mount_point = mount_point(path).context("cannot read the volume of the app")?;
        let uuid = volume_uuid(&mount_point)?;
        Ok(SavedVolume { mount_point, uuid })
    }

    fn device(&self, volume: &SavedVolume) -> Lookup<u64> {
        reader::device_now(volume, mount_point, volume_uuid)
    }

    fn bookmark(&self, path: &Path) -> Result<Option<Vec<u8>>> {
        autoreleasepool(|_| {
            let url = file_url(path)?;
            let data = url
                .bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(
                    NSURLBookmarkCreationOptions::empty(),
                    None,
                    None,
                )
                .map_err(|error| anyhow!("{}", error.localizedDescription()))?;
            Ok(Some(data.to_vec()))
        })
    }

    fn resolve(&self, bookmark: &[u8]) -> Lookup<PathBuf> {
        autoreleasepool(|_| {
            let options = NSURLBookmarkResolutionOptions::WithoutUI
                | NSURLBookmarkResolutionOptions::WithoutMounting;
            // SAFETY: a null pointer asks for no answer about a stale bookmark.
            let url = unsafe {
                NSURL::URLByResolvingBookmarkData_options_relativeToURL_bookmarkDataIsStale_error(
                    &NSData::with_bytes(bookmark),
                    options,
                    None,
                    null_mut(),
                )
            };
            match url {
                Ok(url) => url.to_file_path().map_or(Lookup::Unreadable, Lookup::Found),
                Err(error) if says_not_there(&error) => Lookup::Nothing,
                Err(_) => Lookup::Unreadable,
            }
        })
    }

    fn path_of(&self, id: FileId, _: &Path) -> Lookup<PathBuf> {
        let by_id = format!("/.vol/{}/{}", id.device, id.inode);
        let opened = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_EVTONLY)
            .open(by_id);
        match opened.and_then(|file| path_of_open(&file)) {
            Ok(path) => Lookup::Found(path),
            Err(error) if error.kind() == ErrorKind::NotFound => Lookup::Nothing,
            Err(_) => Lookup::Unreadable,
        }
    }

    fn in_trash(&self, path: &Path) -> Option<bool> {
        autoreleasepool(|_| {
            let url = file_url(path).ok()?;
            let mut relationship = NSURLRelationship::Other;
            // SAFETY: a writable value of the right type. An empty domain asks for the Trash of
            // the volume that the item is on.
            unsafe {
                NSFileManager::defaultManager()
                    .getRelationship_ofDirectory_inDomain_toItemAtURL_error(
                        NonNull::from(&mut relationship),
                        NSSearchPathDirectory::TrashDirectory,
                        NSSearchPathDomainMask::empty(),
                        &url,
                    )
            }
            .ok()?;
            Some(relationship == NSURLRelationship::Contains)
        })
    }

    fn file_in(&self, folder: &Path, wanted: &dyn Fn(&OsStr) -> bool) -> Lookup<PathBuf> {
        reader::file_in(folder, wanted)
    }
}

fn file_url(path: &Path) -> Result<Retained<NSURL>> {
    NSURL::from_file_path(path).context("the path has no file URL")
}

fn says_not_there(error: &NSError) -> bool {
    // SAFETY: a constant string of Foundation.
    let cocoa = unsafe { NSCocoaErrorDomain };
    *error.domain() == *cocoa
        && [NSFileNoSuchFileError, NSFileReadNoSuchFileError].contains(&error.code())
}

/// The mount point of the volume that `path` is on.
fn mount_point(path: &Path) -> io::Result<PathBuf> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: an all-zero `statfs` is a valid value to be overwritten.
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: a NUL-terminated path and a writable struct of the right type.
    if unsafe { libc::statfs(path.as_ptr(), &mut stat) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the system wrote a NUL-terminated string into the array.
    let name = unsafe { CStr::from_ptr(stat.f_mntonname.as_ptr()) };
    Ok(OsStr::from_bytes(name.to_bytes()).into())
}

/// The UUID of the volume that `path` is on; `None` when its file system has none.
fn volume_uuid(path: &Path) -> Result<Option<String>> {
    autoreleasepool(|_| {
        let mut value = None;
        // SAFETY: the value of this key is a string, and its class is checked below.
        unsafe {
            file_url(path)?.getResourceValue_forKey_error(&mut value, NSURLVolumeUUIDStringKey)
        }
        .map_err(|error| anyhow!("{}", error.localizedDescription()))?;
        value
            .map(|value| {
                let text = value.downcast::<NSString>();
                Ok(text.map_err(|_| anyhow!("not a string"))?.to_string())
            })
            .transpose()
    })
}

/// The path that the open `file` has now.
fn path_of_open(file: &File) -> io::Result<PathBuf> {
    let mut path = [0u8; libc::PATH_MAX as usize];
    // SAFETY: an open file and a buffer of the size that `F_GETPATH` needs.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let path = CStr::from_bytes_until_nul(&path).map_err(io::Error::other)?;
    Ok(OsStr::from_bytes(path.to_bytes()).into())
}
