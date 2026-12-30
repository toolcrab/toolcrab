//! The removal watcher's job in the user's systemd: a path unit that notices a change of the
//! program file, and a service that starts the kept copy when that file is gone. The service is
//! also the check at login. The texts are plain Rust, without file access.
//!
//! Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};

use crate::login_item::remove_entry;
use crate::removal_watch::trigger::{InstalledApp, WatcherSystem, is_there};

/// How long one `systemctl` may run.
const LIMIT: Duration = Duration::from_secs(25);

const PATH_TARGET: &str = "default.target";
const SERVICE_TARGET: &str = "graphical-session.target";

/// The path unit that starts the service of the same name when the file `program` changes.
pub fn path_unit(program: &Path) -> Result<String> {
    Ok(format!(
        "[Path]\n\
         PathChanged={}\n\
         [Install]\n\
         WantedBy={PATH_TARGET}\n",
        whole_line_path(program)?,
    ))
}

/// The service that starts `kept` with `args` when `program` is missing; systemd skips the start
/// when it is there, or when the session has no display.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
pub fn service_unit(kept: &Path, args: &[&str], program: &Path) -> Result<String> {
    let program = whole_line_path(program)?;
    let command = std::iter::once(command_path(kept))
        .chain(args.iter().map(|arg| argument(arg)))
        .collect::<Result<Vec<_>>>()?
        .join(" ");
    Ok(format!(
        "[Unit]\n\
         ConditionPathExists=!{program}\n\
         ConditionEnvironment=|WAYLAND_DISPLAY\n\
         ConditionEnvironment=|DISPLAY\n\
         PartOf={SERVICE_TARGET}\n\
         After={SERVICE_TARGET}\n\
         StartLimitIntervalSec=0\n\
         [Service]\n\
         Type=exec\n\
         ExecStart={command}\n\
         [Install]\n\
         WantedBy={SERVICE_TARGET}\n"
    ))
}

/// `path` as a value that systemd takes as it stands, up to the end of the line: only `%` is
/// special. An error for a path that would be read back as another one.
fn whole_line_path(path: &Path) -> Result<String> {
    let text = one_line(path_text(path)?)?;
    let backslashes = text.len() - text.trim_end_matches('\\').len();
    ensure!(
        !text.ends_with([' ', '\t']) && backslashes % 2 == 0,
        "a unit cannot hold a path with the end of {text:?}"
    );
    Ok(text.replace('%', "%%"))
}

/// `path` as the first word of `ExecStart=`. An error for a character that systemd refuses in the
/// path of a program, quoted or not.
fn command_path(path: &Path) -> Result<String> {
    let text = path_text(path)?;
    let refused = |c: char| c.is_ascii_control() || matches!(c, '"' | '\'' | '\\');
    ensure!(
        !text.contains(refused),
        "systemd cannot start a program at {text:?}"
    );
    Ok(quoted(&text.replace('%', "%%")))
}

/// `text` as a later word of `ExecStart=`, where `$` would name a variable.
fn argument(text: &str) -> Result<String> {
    let text = one_line(text)?;
    Ok(quoted(&text.replace('%', "%%").replace('$', "$$")))
}

fn quoted(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+=:,%$".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        return word.to_string();
    }
    format!("\"{}\"", word.replace('\\', "\\\\").replace('"', "\\\""))
}

fn path_text(path: &Path) -> Result<&str> {
    let text = path
        .to_str()
        .with_context(|| format!("the path {} is not Unicode", path.display()))?;
    ensure!(text.starts_with('/'), "the path {text:?} is not absolute");
    Ok(text)
}

fn one_line(text: &str) -> Result<&str> {
    ensure!(
        !text.contains(['\n', '\r', '\0']),
        "a unit cannot hold the line break or NUL in {text:?}"
    );
    Ok(text)
}

/// This user's systemd.
#[derive(Debug, Clone)]
pub struct Systemd {
    /// The program that talks to systemd.
    pub systemctl: PathBuf,
    /// The user's runtime folder (`$XDG_RUNTIME_DIR`); the user's systemd has its socket there.
    pub runtime: PathBuf,
}

impl Systemd {
    /// The systemd of the user who runs this program.
    #[cfg(target_os = "linux")]
    pub fn watcher() -> Self {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| format!("/run/user/{}", crate::unix::current_uid()).into());
        Self {
            systemctl: "systemctl".into(),
            runtime,
        }
    }

    /// Runs `systemctl --user` with `args` and gives what it printed.
    fn run(&self, args: &[&str]) -> Result<String> {
        let mut command = Command::new(&self.systemctl);
        command
            .arg("--user")
            .args(args)
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .stdin(Stdio::null());
        let output = crate::output_within(command, LIMIT)?;
        if !output.status.success() {
            let said = String::from_utf8_lossy(&output.stderr);
            bail!(
                "systemctl {}: {}: {}",
                args.join(" "),
                output.status,
                said.trim()
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// The value of `property` of `unit`; empty for a unit that systemd does not know.
    fn property(&self, unit: &str, property: &str) -> Result<String> {
        let shown = self.run(&["show", &format!("--property={property}"), unit])?;
        let value = shown.trim().strip_prefix(property);
        value
            .and_then(|rest| rest.strip_prefix('='))
            .map(str::to_string)
            .with_context(|| format!("systemctl show {unit}: {shown:?}"))
    }

    /// Stops `unit`, also when its file is gone, and forgets that it failed.
    fn stop(&self, unit: &str) -> Result<()> {
        if !matches!(self.active(unit)?.as_str(), "inactive" | "failed") {
            self.run(&["stop", unit])?;
        }
        if self.active(unit)? == "failed" {
            self.run(&["reset-failed", unit])?;
        }
        Ok(())
    }

    fn active(&self, unit: &str) -> Result<String> {
        self.property(unit, "ActiveState")
    }

    /// Takes the units out of their targets, so that no login starts them. Every part is tried;
    /// the error is the first one.
    fn disable(&self, job_files: &[PathBuf]) -> Result<()> {
        let mut results = job_files
            .iter()
            .map(|file| remove_link(&wanted_link(file)?))
            .collect::<Vec<_>>();
        if self.is_available() {
            results.push(self.run(&["daemon-reload"]).map(drop));
        }
        results.into_iter().collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Path,
    Service,
}

fn kind(unit_file: &Path) -> Result<Kind> {
    match unit_file.extension().and_then(|end| end.to_str()) {
        Some("path") => Ok(Kind::Path),
        Some("service") => Ok(Kind::Service),
        _ => bail!("{} is not a unit of the watcher", unit_file.display()),
    }
}

fn unit_name(unit_file: &Path) -> Result<&str> {
    unit_file
        .file_name()
        .and_then(|name| name.to_str())
        .with_context(|| format!("{} names no unit", unit_file.display()))
}

/// The link that `systemctl enable` makes for `unit_file`.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
fn wanted_link(unit_file: &Path) -> Result<PathBuf> {
    let target = match kind(unit_file)? {
        Kind::Path => PATH_TARGET,
        Kind::Service => SERVICE_TARGET,
    };
    let wants = unit_file.with_file_name(format!("{target}.wants"));
    Ok(wants.join(unit_name(unit_file)?))
}

/// Removes `link`, and its folder when that is empty then.
fn remove_link(link: &Path) -> Result<()> {
    remove_entry(link)?;
    if let Some(folder) = link.parent() {
        let _ = std::fs::remove_dir(folder);
    }
    Ok(())
}

impl WatcherSystem for Systemd {
    fn is_available(&self) -> bool {
        self.runtime.join("systemd").is_dir()
    }

    fn job_text(
        &self,
        job_file: &Path,
        kept: &Path,
        args: &[&str],
        app: &InstalledApp,
    ) -> Result<String> {
        match kind(job_file)? {
            Kind::Path => path_unit(&app.program),
            Kind::Service => service_unit(kept, args, &app.program),
        }
    }

    /// The copy of one file, on the disk when this returns.
    fn copy_app(&self, from: &Path, to: &Path) -> Result<()> {
        std::fs::copy(from, to)
            .and_then(|_| File::open(to)?.sync_all())
            .with_context(|| format!("cannot copy {} to {}", from.display(), to.display()))
    }

    fn is_loaded(&self, job_files: &[PathBuf]) -> Result<bool> {
        for file in job_files {
            let unit = unit_name(file)?;
            let watching = kind(file)? == Kind::Service || self.active(unit)? == "active";
            if !watching || self.property(unit, "UnitFileState")? != "enabled" {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Links that are left are found without a systemd too.
    fn is_any_part_left(&self, job_files: &[PathBuf]) -> Result<bool> {
        for file in job_files {
            if is_there(&wanted_link(file)?)? {
                return Ok(true);
            }
        }
        if !self.is_available() {
            return Ok(false);
        }
        for file in job_files {
            let unit = unit_name(file)?;
            if self.active(unit)? != "inactive" || self.property(unit, "LoadState")? == "loaded" {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn load(&self, job_files: &[PathBuf]) -> Result<()> {
        let mut enable = vec!["enable", "--now"];
        for file in job_files {
            enable.push(unit_name(file)?);
        }
        self.run(&["daemon-reload"])?;
        self.run(&enable).map(drop)
    }

    fn unload(&self, job_files: &[PathBuf]) -> Result<()> {
        let mut results = Vec::new();
        if self.is_available() {
            results.extend(job_files.iter().map(|file| self.stop(unit_name(file)?)));
        }
        results.push(self.disable(job_files));
        results.into_iter().collect()
    }

    /// Does not stop the service, which is this process: it runs on and must end itself.
    fn unload_own(&self, job_files: &[PathBuf]) -> Result<()> {
        let mut results = Vec::new();
        for file in job_files {
            if kind(file)? == Kind::Path {
                results.push(self.stop(unit_name(file)?));
            }
        }
        results.push(self.disable(job_files));
        results.into_iter().collect()
    }
}

#[cfg(test)]
mod tests;
