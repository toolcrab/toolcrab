//! Test helpers for the crates whose models download through this crate: a sparse install of a
//! model file and a scripted [`Fetch`].

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use crate::set::Fetch;
use crate::{DownloadError, File};

/// Writes file `name` of `bytes`, sparse: it takes no disk space on any OS.
pub fn install(dir: &Path, name: &str, bytes: u64) {
    fs::create_dir_all(dir).unwrap();
    let file = fs::File::create(dir.join(name)).unwrap();
    sparse(&file);
    file.set_len(bytes).unwrap();
}

/// Marks `file` sparse: NTFS fills a grown file with zeros on disk otherwise.
#[cfg(target_os = "windows")]
fn sparse(file: &fs::File) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::FSCTL_SET_SPARSE;
    let mut returned = 0;
    // SAFETY: the handle of an open file; the control code takes no buffers.
    unsafe {
        DeviceIoControl(
            HANDLE(file.as_raw_handle()),
            FSCTL_SET_SPARSE,
            None,
            0,
            None,
            0,
            Some(&mut returned),
            None,
        )
    }
    .unwrap();
}

/// APFS and the Linux file systems keep a grown file sparse by themselves.
#[cfg(not(target_os = "windows"))]
fn sparse(_: &fs::File) {}

/// How a fetch of the fake ends.
pub enum Step {
    /// Writes the file with its size, sparse.
    Install,
    Fail(DownloadError),
    /// Reports half the file, then waits for a `Step` on this channel; a cancel ends it.
    Wait(Receiver<Step>),
    /// Reports half the file, then waits for this channel as a stalled read does, deaf to a
    /// cancel; then ends as cancelled.
    Stall(Receiver<()>),
}

/// Puts each file as the last [`Step`] left in the list says and takes it off;
/// [`Step::Install`] once none is left.
#[derive(Default)]
pub struct FakeFetch(pub Mutex<Vec<Step>>);

impl Fetch for FakeFetch {
    fn fetch(
        &self,
        file: &File,
        dir: &Path,
        cancel: &AtomicBool,
        progress: &dyn Fn(u64, u64),
    ) -> Result<PathBuf, DownloadError> {
        let mut step = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop()
            .unwrap_or(Step::Install);
        loop {
            match step {
                Step::Install => {
                    install(dir, file.name, file.bytes);
                    progress(file.bytes, file.bytes);
                    return Ok(dir.join(file.name));
                }
                Step::Fail(error) => return Err(error),
                Step::Stall(ref free) => {
                    progress(file.bytes / 2, file.bytes);
                    let _ = free.recv();
                    return Err(DownloadError::Cancelled);
                }
                Step::Wait(ref next) => {
                    progress(file.bytes / 2, file.bytes);
                    loop {
                        if cancel.load(Ordering::Relaxed) {
                            return Err(DownloadError::Cancelled);
                        }
                        if let Ok(then) = next.recv_timeout(Duration::from_millis(1)) {
                            step = then;
                            break;
                        }
                    }
                }
            }
        }
    }
}
