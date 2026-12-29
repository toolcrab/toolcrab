//! The removal watcher's job in launchd, and the clone of the app bundle that it starts.

use std::ffi::{CString, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::removal_watch::trigger::{InstalledApp, WATCHER_ID, WatcherSystem, launch_agent};

/// How long one `launchctl` may run, and how long an unloaded job may take to go: more than the 20
/// seconds after which launchd kills a job's process.
const LIMIT: Duration = Duration::from_secs(25);

/// The time between two looks whether an unloaded job is gone.
const GONE_POLL: Duration = Duration::from_millis(50);

/// `launchctl print`: the user has no such domain (not logged in on the screen), or it has no such
/// job.
const NO_DOMAIN: i32 = 112;
const NO_JOB: i32 = 113;

/// One job of this user in launchd.
#[derive(Debug, Clone)]
pub struct Launchd {
    pub label: String,
    /// The program that talks to launchd.
    pub launchctl: PathBuf,
}

impl Launchd {
    /// The watcher's real job.
    pub fn watcher() -> Self {
        Self {
            label: WATCHER_ID.to_string(),
            launchctl: "/bin/launchctl".into(),
        }
    }

    fn domain() -> String {
        format!("gui/{}", crate::unix::current_uid())
    }

    fn target(&self) -> String {
        format!("{}/{}", Self::domain(), self.label)
    }

    fn run(&self, args: &[&OsStr]) -> Result<Output> {
        let mut command = Command::new(&self.launchctl);
        command.args(args).stdin(Stdio::null());
        crate::output_within(command, LIMIT)
    }

    fn holds_job(&self) -> Result<bool> {
        let output = self.run(&["print".as_ref(), self.target().as_ref()])?;
        match output.status.code() {
            Some(0) => Ok(true),
            Some(NO_DOMAIN | NO_JOB) => Ok(false),
            _ => bail!("cannot ask for {}: {}", self.label, failure(&output)),
        }
    }
}

/// What a failed `launchctl` said.
fn failure(output: &Output) -> String {
    let said = String::from_utf8_lossy(&output.stderr);
    format!("{}: {}", output.status, said.trim())
}

impl WatcherSystem for Launchd {
    fn is_available(&self) -> bool {
        true
    }

    fn job_text(
        &self,
        _job_file: &Path,
        kept: &Path,
        args: &[&str],
        app: &InstalledApp,
    ) -> Result<String> {
        launch_agent(&self.label, kept, args, &[&app.program, &app.place])
    }

    /// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
    fn copy_app(&self, from: &Path, to: &Path) -> Result<()> {
        let text = |path: &Path| CString::new(path.as_os_str().as_bytes());
        let (source, target) = (text(from)?, text(to)?);
        let flags = libc::COPYFILE_CLONE | libc::COPYFILE_RECURSIVE;
        // SAFETY: two NUL-terminated paths; a null state is allowed and means the defaults.
        let copied = unsafe {
            libc::copyfile(
                source.as_ptr(),
                target.as_ptr(),
                std::ptr::null_mut(),
                flags,
            )
        };
        if copied != 0 {
            return Err(std::io::Error::last_os_error())
                .with_context(|| format!("cannot copy {} to {}", from.display(), to.display()));
        }
        Ok(())
    }

    fn is_loaded(&self, _job_files: &[PathBuf]) -> Result<bool> {
        self.holds_job()
    }

    /// The same as [`WatcherSystem::is_loaded`]: launchd holds a job whole or not at all.
    fn is_any_part_left(&self, _job_files: &[PathBuf]) -> Result<bool> {
        self.holds_job()
    }

    fn load(&self, job_files: &[PathBuf]) -> Result<()> {
        let domain = Self::domain();
        let mut args: Vec<&OsStr> = vec!["bootstrap".as_ref(), domain.as_ref()];
        args.extend(job_files.iter().map(|file| file.as_os_str()));
        let output = self.run(&args)?;
        if !output.status.success() {
            bail!("cannot load {}: {}", self.label, failure(&output));
        }
        Ok(())
    }

    fn unload(&self, _job_files: &[PathBuf]) -> Result<()> {
        if !self.holds_job()? {
            return Ok(());
        }
        let output = self.run(&["bootout".as_ref(), self.target().as_ref()])?;
        let deadline = Instant::now() + LIMIT;
        while self.holds_job()? {
            if Instant::now() >= deadline {
                bail!("cannot unload {}: {}", self.label, failure(&output));
            }
            std::thread::sleep(GONE_POLL);
        }
        Ok(())
    }

    fn unload_own(&self, job_files: &[PathBuf]) -> Result<()> {
        self.unload(job_files)
    }
}

#[cfg(test)]
mod tests;
