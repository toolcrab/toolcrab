//! What Toolcrab itself does with the watcher of this user. [`watched_program`] and [`remove`] block
//! on the disk and on the system's tools, and give an error in a test build and in a debug build
//! ([`places`]).

use std::path::{Path, PathBuf};

use anyhow::Result;
use toolcrab_platform::removal_watch::trigger::{self, WatcherPlaces, WatcherSystem};
use toolcrab_platform::{EntryProgram, EntryRemoval};

use super::this_system::{SystemJob, places, this_build_may_reach_the_watcher};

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
