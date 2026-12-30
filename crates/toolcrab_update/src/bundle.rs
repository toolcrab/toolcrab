//! The macOS app bundle: unpacking a release zip, checking a bundle (bundle id, version, our
//! Developer ID signature, Gatekeeper) and swapping a new bundle in with a rollback. The macOS
//! tools run through [`Tools`] and renames through a function, so every step is tested on every
//! OS.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::version::Version;

/// The bundle id of the release app.
pub const BUNDLE_ID: &str = "org.toolcrab.Toolcrab";
/// The bundle's folder name in the release zip and in Applications.
pub const APP_NAME: &str = "Toolcrab.app";
/// The code requirement a release bundle meets: our bundle id, a certificate chain to Apple's
/// root, Apple's Developer ID intermediate (`6.2.6`), a Developer ID Application leaf
/// (`6.1.13`) of our team. It is the release app's designated requirement
/// (`codesign -d -r-`).
pub const REQUIREMENT: &str = "identifier \"org.toolcrab.Toolcrab\" and anchor apple generic \
     and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
     and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
     and certificate leaf[subject.OU] = \"8S7Z2T53LB\"";

pub const DITTO: &str = "/usr/bin/ditto";
pub const CODESIGN: &str = "/usr/bin/codesign";
pub const SPCTL: &str = "/usr/sbin/spctl";
pub const PLUTIL: &str = "/usr/bin/plutil";
pub const XATTR: &str = "/usr/bin/xattr";
pub const OPEN: &str = "/usr/bin/open";

/// A tool is stopped when it runs longer than this.
pub const TOOL_TIMEOUT: Duration = Duration::from_secs(120);

/// What a finished tool gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// It exited with status 0.
    pub success: bool,
    pub stdout: String,
}

/// Runs the macOS tools.
pub trait Tools: Send + Sync {
    /// Runs `program` (an absolute path) with `args`; `None` when it could not start or ran
    /// past [`TOOL_TIMEOUT`].
    fn run(&self, program: &str, args: &[OsString]) -> Option<Output>;
}

/// [`Tools`] of the running program: no shell, an empty environment but a fixed `PATH`, no
/// input, a timeout.
pub struct RealTools;

impl Tools for RealTools {
    fn run(&self, program: &str, args: &[OsString]) -> Option<Output> {
        let mut child = Command::new(program)
            .args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .inspect_err(|error| log::warn!("update: cannot run {program}: {error}"))
            .ok()?;
        let mut stdout = child.stdout.take()?;
        let reader = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = io::Read::read_to_string(&mut stdout, &mut text);
            text
        });
        let deadline = Instant::now() + TOOL_TIMEOUT;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                _ => {
                    log::warn!("update: {program} did not finish in time");
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        };
        Some(Output {
            success: status.success(),
            stdout: reader.join().unwrap_or_default(),
        })
    }
}

/// Why a bundle was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// `ditto` could not unpack the zip.
    Unpack,
    /// No `Toolcrab.app` folder where it should be.
    NoApp,
    /// Another bundle id.
    OtherApp,
    /// Another version than the one announced.
    OtherVersion,
    /// No valid signature with our Developer ID.
    Signature,
    /// Gatekeeper does not accept it (not notarised).
    Gatekeeper,
}

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

fn with_path(args: &[&str], path: &Path) -> Vec<OsString> {
    let mut args = os(args);
    args.push(path.as_os_str().to_owned());
    args
}

fn ran(tools: &dyn Tools, program: &str, args: &[OsString]) -> bool {
    tools
        .run(program, args)
        .is_some_and(|output| output.success)
}

/// Unpacks the release zip `zip` into the empty folder `into` and drops the quarantine mark
/// from what came out; the new bundle's path.
///
/// Decision record: `docs/adr/0104-update-install-steps.md`.
pub fn unpack(tools: &dyn Tools, zip: &Path, into: &Path) -> Result<PathBuf, Refusal> {
    let mut args = with_path(&["-x", "-k"], zip);
    args.push(into.as_os_str().to_owned());
    if !ran(tools, DITTO, &args) {
        return Err(Refusal::Unpack);
    }
    let app = into.join(APP_NAME);
    if !is_real_dir(&app) {
        return Err(Refusal::NoApp);
    }
    drop_quarantine(tools, &app);
    Ok(app)
}

/// Copies the bundle `from` to `to` (which must not exist) with `ditto`, which keeps the
/// signature's links and attributes, and drops the quarantine mark of the copy.
pub fn copy(tools: &dyn Tools, from: &Path, to: &Path) -> bool {
    let mut args = vec![from.as_os_str().to_owned()];
    args.push(to.as_os_str().to_owned());
    let copied = ran(tools, DITTO, &args);
    if copied {
        drop_quarantine(tools, to);
    }
    copied
}

/// Removes the quarantine mark from `app` and all inside it; a missing mark is fine.
fn drop_quarantine(tools: &dyn Tools, app: &Path) {
    let _ = tools.run(XATTR, &with_path(&["-dr", "com.apple.quarantine"], app));
}

/// A folder itself, not a link to one.
fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// The bundle id in the `Info.plist` of the bundle at `app`; `None` when it cannot be read.
pub fn bundle_id(tools: &dyn Tools, app: &Path) -> Option<String> {
    info(tools, app, "CFBundleIdentifier")
}

/// The value of `key` in the bundle's `Info.plist`.
fn info(tools: &dyn Tools, app: &Path, key: &str) -> Option<String> {
    let plist = app.join("Contents").join("Info.plist");
    let mut args = os(&["-extract", key, "raw", "-o", "-"]);
    args.push(plist.into_os_string());
    let output = tools.run(PLUTIL, &args).filter(|output| output.success)?;
    Some(output.stdout.trim().to_string())
}

/// The bundle's version as `Info.plist` writes it: only the numbers, no pre-release part.
pub fn bundle_version(version: &Version) -> String {
    format!("{}.{}.{}", version.major, version.minor, version.patch)
}

/// The bundle at `app` has a valid signature, sealed resources included, that meets
/// [`REQUIREMENT`].
pub fn signed_by_us(tools: &dyn Tools, app: &Path) -> bool {
    let requirement = format!("-R={REQUIREMENT}");
    let args = with_path(&["--verify", "--deep", "--strict", &requirement], app);
    ran(tools, CODESIGN, &args)
}

/// Checks the bundle at `app` before it replaces the installed one: our bundle id, the
/// `announced` version, our signature, then Gatekeeper.
pub fn check(tools: &dyn Tools, app: &Path, announced: &Version) -> Result<(), Refusal> {
    if !is_real_dir(app) {
        return Err(Refusal::NoApp);
    }
    if info(tools, app, "CFBundleIdentifier").as_deref() != Some(BUNDLE_ID) {
        return Err(Refusal::OtherApp);
    }
    if info(tools, app, "CFBundleShortVersionString") != Some(bundle_version(announced)) {
        return Err(Refusal::OtherVersion);
    }
    if !signed_by_us(tools, app) {
        return Err(Refusal::Signature);
    }
    if !ran(
        tools,
        SPCTL,
        &with_path(&["--assess", "--type", "execute"], app),
    ) {
        return Err(Refusal::Gatekeeper);
    }
    Ok(())
}

/// The hidden name that releases up to 0.5.0 gave every app they moved aside, whatever its own
/// name: an app under it does not tell which bundle of the folder it was.
pub const SHARED_HIDDEN_NAME: &str = ".toolcrab-update-old";
const HIDDEN_PREFIX: &str = ".toolcrab-old-";

/// Where the installed app bundle `target` is while a new one takes its place: in the same folder,
/// hidden, under a name that belongs to `target` alone and does not end in `.app`, so that Finder
/// and Launch Services pass it by.
///
/// Decision record: `docs/adr/0119-stranded-app-never-deleted.md`.
pub fn hidden(target: &Path) -> PathBuf {
    let mut name = OsString::from(HIDDEN_PREFIX);
    name.push(target.file_stem().unwrap_or_default());
    target.with_file_name(name)
}

/// Where the stranded app of `target` is: nothing is at `target`, and an app is beside it at
/// [`hidden`] or under [`SHARED_HIDDEN_NAME`]. `None` when the app is not stranded. Reads the disk.
///
/// Decision record: `docs/adr/0119-stranded-app-never-deleted.md`.
pub fn stranded_at(target: &Path) -> Option<PathBuf> {
    if is_there(target) {
        return None;
    }
    [hidden(target), target.with_file_name(SHARED_HIDDEN_NAME)]
        .into_iter()
        .find(|aside| is_real_dir(aside))
}

fn is_there(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Removes what an earlier swap left at [`hidden`], but only while an app is at `target`.
///
/// Decision record: `docs/adr/0119-stranded-app-never-deleted.md`.
pub fn clear_leftover(target: &Path) {
    let aside = hidden(target);
    if !is_there(target) || !is_there(&aside) {
        return;
    }
    let removed = if is_real_dir(&aside) {
        std::fs::remove_dir_all(&aside)
    } else {
        std::fs::remove_file(&aside)
    };
    if let Err(error) = removed {
        log::warn!("update: cannot remove {}: {error}", aside.display());
    }
}

/// Puts the bundle `new` at `target` (same volume). An installed app there goes to [`hidden`]
/// ([`swap`]), in place of an older leftover. When the app is stranded ([`stranded_at`]), `new`
/// goes to the empty place and the hidden app stays; [`SwapError::Stranded`] when it cannot.
///
/// Decision record: `docs/adr/0119-stranded-app-never-deleted.md`.
pub fn put_in_place(
    new: &Path,
    target: &Path,
    rename: &mut dyn FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<(), SwapError> {
    if let Some(aside) = stranded_at(target) {
        return rename(new, target).map_err(|error| {
            log::error!(
                "update: cannot move the new app in, the installed one is at {}: {error}",
                aside.display()
            );
            SwapError::Stranded
        });
    }
    clear_leftover(target);
    swap(new, target, &hidden(target), rename)
}

/// How a swap failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwapError {
    /// The installed bundle could not be moved aside; nothing changed.
    Aside,
    /// The new bundle could not be moved in; the installed one is back at its path.
    RolledBack,
    /// The new bundle could not be moved in and the installed one is not at its place: it is
    /// beside it under a hidden name ([`stranded_at`]).
    Stranded,
}

/// Puts the bundle `new` at `target` (same volume): the installed bundle is renamed to
/// `aside` first and back again when `new` cannot follow, so a working app stays at `target`.
/// `aside` is left for the caller to remove once this program has quit.
pub fn swap(
    new: &Path,
    target: &Path,
    aside: &Path,
    rename: &mut dyn FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<(), SwapError> {
    if let Err(error) = rename(target, aside) {
        log::warn!("update: cannot move the installed app aside: {error}");
        return Err(SwapError::Aside);
    }
    let Err(error) = rename(new, target) else {
        return Ok(());
    };
    log::warn!("update: cannot move the new app in: {error}");
    match rename(aside, target) {
        Ok(()) => Err(SwapError::RolledBack),
        Err(error) => {
            log::error!(
                "update: cannot put the installed app back, it is at {}: {error}",
                aside.display()
            );
            Err(SwapError::Stranded)
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
