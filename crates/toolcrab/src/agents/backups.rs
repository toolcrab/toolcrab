//! The copies [`config_file::apply`] keeps beside the config files of other programs
//! (`<file>.toolcrab-backup`): [`clear`] removes them when Toolcrab is uninstalled.

use std::path::{Path, PathBuf};

use super::config_file::{self, FileError};
use super::connect::Owner;
use super::status_bridge;
use super::{AgentId, Os, System};

/// The agents whose config files Toolcrab edits.
pub(crate) const EDITED: [AgentId; 3] = [
    AgentId::ClaudeCode,
    AgentId::ClaudeDesktop,
    AgentId::OpenCode,
];

/// One backup that was there, and what became of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backup {
    pub path: PathBuf,
    pub outcome: Outcome,
}

/// What [`clear`] did with a backup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Removed,
    /// Kept: its file still holds what another copy of Toolcrab added, and nothing of this one's.
    OtherCopy,
    /// Kept: its file still holds something of this copy's.
    StillHeld,
    /// Kept: its file cannot be read.
    Unchecked(FileError),
    /// Kept: the user's status line in Toolcrab's own file cannot be read, so this copy of Claude
    /// Code's settings may help to set it again.
    LineLost,
    /// The backup could not be removed, for this reason.
    Failed(String),
}

/// Removes the backup of each config file and of Claude Code's settings in which nothing of
/// Toolcrab's is left, and any half-written one. `owner` tells this copy's entries from another's;
/// `saved` is the file that keeps the user's status line. Lists only the backups that were there.
/// Blocking.
///
/// Decision record: `docs/adr/0136-uninstall-leaves-no-entry-or-backup-unsaid.md`.
pub fn clear(os: Os, system: &dyn System, saved: &Path, owner: Owner) -> Vec<Backup> {
    let mut found = Vec::new();
    for id in EDITED {
        for file in id.agent().config_files(os, system) {
            clear_one(system, &file, &mut found, || {
                kept(os, system, &file, owner, |text, takes| {
                    let places = config_file::removal_places(os, system, id)?;
                    config_file::holds_entry_at(id, &file, text, &places, takes)
                })
            });
        }
    }
    if let Some(file) = status_bridge::settings_file(os, system) {
        clear_one(system, &file, &mut found, || {
            kept(os, system, &file, owner, |text, takes| {
                status_bridge::holds(&file, text, takes)
            })
            .or_else(|| {
                status_bridge::kept_line(system, saved)
                    .is_err()
                    .then_some(Outcome::LineLost)
            })
        });
    }
    found
}

/// The path a `backup` has while it is written.
pub(crate) fn half_written(backup: &Path) -> PathBuf {
    let mut name = backup.as_os_str().to_owned();
    name.push(".tmp");
    name.into()
}

/// Clears the backup of `file` unless `keep` gives a reason not to.
fn clear_one(
    system: &dyn System,
    file: &Path,
    found: &mut Vec<Backup>,
    keep: impl FnOnce() -> Option<Outcome>,
) {
    let backup = config_file::backup_path(file);
    let mut remove = |path: PathBuf| {
        let outcome = match system.remove_file(&path) {
            Ok(true) => Outcome::Removed,
            Ok(false) => return,
            Err(error) => Outcome::Failed(error.to_string()),
        };
        found.push(Backup { path, outcome });
    };
    remove(half_written(&backup));
    if !system.exists(&backup) {
        return;
    }
    match keep() {
        None => remove(backup),
        Some(outcome) => found.push(Backup {
            path: backup,
            outcome,
        }),
    }
}

/// Why the backup of `file` stays, by what `holds` finds in its text; `None` when nothing of
/// Toolcrab's is there, also when there is no file.
fn kept(
    os: Os,
    system: &dyn System,
    file: &Path,
    owner: Owner,
    holds: impl Fn(&str, &dyn Fn(Option<&str>) -> bool) -> Result<bool, FileError>,
) -> Option<Outcome> {
    let look = || {
        let Some(text) = config_file::read(system, file)? else {
            return Ok(None);
        };
        let ours = |program: Option<&str>| owner.takes(os, system, program);
        Ok(if holds(&text, &ours)? {
            Some(Outcome::StillHeld)
        } else if holds(&text, &|_| true)? {
            Some(Outcome::OtherCopy)
        } else {
            None
        })
    };
    look().unwrap_or_else(|error| Some(Outcome::Unchecked(error)))
}
