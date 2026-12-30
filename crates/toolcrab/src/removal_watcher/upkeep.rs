//! What Toolcrab itself does with the watcher of this user. [`renew`], [`watched_program`] and
//! [`remove`] block on the disk and on the system's tools. In a test build and in a debug build
//! [`renew`] does nothing, and the other two give an error ([`places`]).

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use anyhow::{Context, Result};
use toolcrab_platform::removal_watch::reader;
use toolcrab_platform::removal_watch::trigger::{
    self, Action, InstalledApp, WatcherPlaces, WatcherSystem,
};
use toolcrab_platform::{EntryProgram, EntryRemoval};

use super::this_system::{COMMAND, SystemJob, places, this_build_may_reach_the_watcher};
use crate::agents::status_bridge::SAVED_FILE;
use crate::agents::{Os, RealSystem};
use crate::settings_window::agents_page::cli_path;
use crate::uninstall::{self, Real};

/// What [`renew_with`] asks of the running app.
trait RunningApp {
    /// As [`trigger::installed_app`].
    fn installed(&self) -> Option<InstalledApp>;

    /// As [`crate::update::may_be_watched`].
    fn may_be_watched(&self) -> bool;

    /// As [`uninstall::anything_to_clean`]. An error when it cannot be asked.
    fn anything_to_clean(&self) -> Result<bool>;

    fn places(&self) -> Result<WatcherPlaces>;

    /// As [`reader::save`].
    fn save(&self, folder: &Path, app: &Path, program: &Path) -> Result<()>;
}

struct ThisApp;

impl RunningApp for ThisApp {
    fn installed(&self) -> Option<InstalledApp> {
        trigger::installed_app(env!("CARGO_PKG_VERSION"))
    }

    fn may_be_watched(&self) -> bool {
        crate::update::may_be_watched()
    }

    fn anything_to_clean(&self) -> Result<bool> {
        let dirs = toolcrab_platform::app_dirs()?;
        let endpoint = crate::ipc::endpoint()?;
        Ok(uninstall::anything_to_clean(&Real {
            os: Os::CURRENT,
            system: &RealSystem,
            detections: &[],
            cli: Path::new(cli_path()),
            saved: &dirs.data.join(SAVED_FILE),
            outside: &uninstall::Here { endpoint },
        }))
    }

    fn places(&self) -> Result<WatcherPlaces> {
        places()
    }

    fn save(&self, folder: &Path, app: &Path, program: &Path) -> Result<()> {
        reader::save(folder, app, program)
    }
}

/// Brings the watcher in line with this copy of Toolcrab: installs or renews it while there is
/// something to clean, else removes this copy's own. Changes nothing for a copy that gets no watcher.
/// After an error the next call goes on. Of two calls at once, the second waits. May wait for the
/// login shell ([`uninstall::anything_to_clean`]), so never call it on the main thread.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
pub fn renew() -> Result<()> {
    renew_with(&ThisApp, &SystemJob::watcher()).map(drop)
}

/// [`renew`] for `running`. [`Action::NotHere`] also after a removal.
fn renew_with(running: &impl RunningApp, system: &impl WatcherSystem) -> Result<Action> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);

    let Some(app) = running.installed() else {
        return Ok(Action::NotHere);
    };
    if !running.may_be_watched() {
        return Ok(Action::NotHere);
    }
    if !running.anything_to_clean()? {
        return match remove_in(running.places(), system, &app.program) {
            EntryRemoval::Failed(error) => Err(error.context("cannot remove the watcher")),
            _ => Ok(Action::NotHere),
        };
    }
    if !system.is_available() {
        return Ok(Action::NotHere);
    }
    let places = running.places()?;
    running
        .save(&places.kept_folder, &app.place, &app.program)
        .context("cannot save the identity of the app")?;
    trigger::install_or_renew(Some(&app), &[COMMAND], &places, system)
}

/// The paths of the watcher's job files, then its folder, there or not; empty when they cannot be
/// told. `None` in a test build and in a debug build, which have no watcher. Reads only the
/// environment.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
pub fn parts() -> Option<Vec<PathBuf>> {
    this_build_may_reach_the_watcher().ok()?;
    Some(places().map_or_else(|_| Vec::new(), parts_of))
}

fn parts_of(places: WatcherPlaces) -> Vec<PathBuf> {
    let mut parts = places.job_files;
    parts.push(places.kept_folder);
    parts
}

/// The program that the watcher watches ([`trigger::watched_program`]); `None` without a watcher.
/// `asking` is the program file of the copy of Toolcrab that asks.
pub fn watched_program(asking: &Path) -> Result<Option<EntryProgram>> {
    trigger::watched_program(&places()?, &SystemJob::watcher(), asking)
}

/// Removes the watcher when it is for the copy of Toolcrab with the program file `asking` to
/// remove ([`trigger::remove_own`]).
pub fn remove(asking: &Path) -> EntryRemoval {
    remove_in(places(), &SystemJob::watcher(), asking)
}

fn remove_in(
    places: Result<WatcherPlaces>,
    system: &impl WatcherSystem,
    asking: &Path,
) -> EntryRemoval {
    match places {
        Ok(places) => trigger::remove_own(&places, system, asking),
        Err(error) => EntryRemoval::Failed(error),
    }
}

#[cfg(test)]
mod tests;
