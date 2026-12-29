//! What is on this computer before an uninstall: the only part of the plan that reads anything.

use std::path::{Path, PathBuf};

use toolcrab_platform::{KeptFor, kept_for};

use super::plan::OsEntry;
use super::quit::Outside;
use crate::agents::backups::{self, EDITED};
use crate::agents::config_file::{self, Change, FileError, Held};
use crate::agents::connect::{self, Owner};
use crate::agents::detect::Detection;
use crate::agents::status_bridge;
use crate::agents::{AgentId, Os, Route, System};

/// What the probes found. A prediction only: a removal looks again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    /// In the order of the detections.
    pub agents: Vec<AgentFacts>,
    /// The backups that exist.
    pub backups: Vec<BackupFact>,
    /// Only looked at when the uninstall quits the app.
    pub running: Running,
    /// Every entry this OS can have; only looked at when the uninstall quits the app.
    pub entries: Vec<(OsEntry, EntrySeen)>,
}

/// What an entry in the OS starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntrySeen {
    /// There is no entry.
    Nothing,
    /// This program, or one that is gone.
    Ours,
    /// Something that keeps the entry from being removed.
    Kept(KeptFor),
    /// The entry could not be read.
    Unsure,
}

/// What runs of Toolcrab.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Running {
    /// [`Seen::Ours`] when an app listens.
    pub app: Seen,
    /// The other processes of this program.
    pub helpers: Seen,
}

/// What one agent holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentFacts {
    pub id: AgentId,
    /// The status line and hooks; `None` for an agent that takes none.
    pub bridge: Option<Seen>,
    /// The MCP entry.
    pub entry: Seen,
}

/// A backup beside a config file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupFact {
    pub path: PathBuf,
    /// What will speak for keeping it when the agents are done.
    pub left: Left,
}

/// What a place holds of Toolcrab's. Of several places the greatest counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Seen {
    #[default]
    Nothing,
    /// Only what another copy of Toolcrab added.
    OtherCopy,
    /// Something of this copy's, which the removal can take out.
    Ours,
    /// It cannot be told without the removal.
    Unsure,
    /// Something is there or may be, but only the agent's CLI could take it out, and that was not
    /// found.
    ByHand,
}

/// What the file of a backup will still hold when the agents are done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Left {
    Nothing,
    /// What another copy of Toolcrab added.
    OtherCopy,
    /// Nothing, but the user's own status line cannot be read.
    LineLost,
    /// It cannot be told without the removal.
    Unsure,
}

/// Reads the config files of `detections` and looks for backups, for the copy of Toolcrab whose
/// program is `cli`. `saved` is the file that keeps the user's own status line. Runs no agent and
/// changes nothing. Leaves [`Facts::running`] and [`Facts::entries`] at their defaults. Blocking.
pub fn look(
    os: Os,
    system: &dyn System,
    detections: &[Detection],
    cli: &Path,
    saved: &Path,
) -> Facts {
    let line = status_bridge::kept_line(system, saved);
    let (bridge, settings_left) = bridge(os, system, cli, line.as_ref().ok());
    let agents: Vec<AgentFacts> = detections
        .iter()
        .map(|detection| AgentFacts {
            id: detection.id,
            bridge: (detection.id == AgentId::ClaudeCode).then_some(bridge),
            entry: entry(os, system, detection, cli),
        })
        .collect();
    let by_cli_unsure = |id: AgentId| {
        let unsure = |agent: &AgentFacts| agent.id == id && agent.entry == Seen::Unsure;
        id.agent().route == Route::Cli && agents.iter().any(unsure)
    };
    let configs = EDITED.into_iter().flat_map(|id| {
        let files = id.agent().config_files(os, system).into_iter();
        files.map(move |file| (id, file))
    });
    let configs = configs.map(|(id, file)| {
        let left = match entry_in(os, system, id, &file, cli) {
            (Seen::Nothing, left) => left,
            _ if by_cli_unsure(id) => Left::Unsure,
            (_, left) => left,
        };
        (file, left)
    });
    let settings = status_bridge::settings_file(os, system).map(|file| {
        let lost = settings_left == Left::Nothing && line.is_err();
        (file, if lost { Left::LineLost } else { settings_left })
    });
    let backups = configs
        .chain(settings)
        .flat_map(|(file, left)| {
            let path = config_file::backup_path(&file);
            let half_written = BackupFact {
                path: backups::half_written(&path),
                left: Left::Nothing,
            };
            [half_written, BackupFact { path, left }]
        })
        .filter(|backup| system.exists(&backup.path))
        .collect();
    Facts {
        agents,
        backups,
        running: Running::default(),
        entries: Vec::new(),
    }
}

/// Reads the entries that `os` can have. Changes nothing. Blocking.
pub fn os_entries(os: Os, outside: &dyn Outside) -> Vec<(OsEntry, EntrySeen)> {
    let seen = |entry| {
        let (Ok(program), Ok(named)) = (outside.program(), outside.entry_program(entry)) else {
            return EntrySeen::Unsure;
        };
        let Some(named) = named else {
            return EntrySeen::Nothing;
        };
        kept_for(&named, &program, |path| std::fs::canonicalize(path))
            .map_or(EntrySeen::Ours, EntrySeen::Kept)
    };
    let entries = OsEntry::of(os).iter();
    entries.map(|entry| (*entry, seen(*entry))).collect()
}

/// What `file` holds, and what is left in it after the change that `plan` makes of its text. `any`
/// tells whether a text holds something of any copy's.
fn in_file(
    system: &dyn System,
    file: &Path,
    plan: impl Fn(String) -> Result<Option<Change>, FileError>,
    any: impl Fn(&str) -> Result<bool, FileError>,
) -> (Seen, Left) {
    let look = || {
        let Some(text) = config_file::read(system, file)? else {
            return Ok((Seen::Nothing, Left::Nothing));
        };
        let change = plan(text.clone())?;
        let other = any(change.as_ref().map_or(&text, |change| &change.after))?;
        let left = if other {
            Left::OtherCopy
        } else {
            Left::Nothing
        };
        Ok::<_, FileError>(match change {
            Some(_) if system.is_read_only(file) => (Seen::Unsure, Left::Unsure),
            Some(_) => (Seen::Ours, left),
            None if other => (Seen::OtherCopy, left),
            None => (Seen::Nothing, left),
        })
    };
    look().unwrap_or((Seen::Unsure, Left::Unsure))
}

/// The status line and hooks in Claude Code's settings, with the user's own `line` to put back.
fn bridge(os: Os, system: &dyn System, cli: &Path, line: Option<&Option<String>>) -> (Seen, Left) {
    let ours = |program: Option<&str>| Owner::This(cli).takes(os, system, program);
    let line = line.and_then(|line| line.as_deref());
    let Some(file) = status_bridge::settings_file(os, system) else {
        return (Seen::Unsure, Left::Unsure);
    };
    in_file(
        system,
        &file,
        |text| status_bridge::plan_remove(&file, Some(text), line, &ours),
        |text| status_bridge::holds(&file, text, &|_| true),
    )
}

/// The MCP entry of `detection`'s agent, as far as its config files tell what the removal finds.
///
/// Decision record: `docs/adr/0137-uninstall-one-plan-one-executor.md`.
fn entry(os: Os, system: &dyn System, detection: &Detection, cli: &Path) -> Seen {
    let id = detection.id;
    let seen = id
        .agent()
        .config_files(os, system)
        .iter()
        .map(|file| entry_in(os, system, id, file, cli).0)
        .max()
        .unwrap_or(Seen::Unsure);
    if id.agent().route != Route::Cli {
        return seen;
    }
    match (&detection.program, seen) {
        (Some(_), _) if connect::cli_may_differ(os, system, id) => Seen::Unsure,
        (None, Seen::Ours | Seen::Unsure) if !EDITED.contains(&id) => Seen::ByHand,
        _ => seen,
    }
}

/// The MCP entry in the config `file` of `id`, and what a removal leaves there.
fn entry_in(os: Os, system: &dyn System, id: AgentId, file: &Path, cli: &Path) -> (Seen, Left) {
    let ours = |program: Option<&str>| Owner::This(cli).takes(os, system, program);
    let held = |text: &str| match id {
        AgentId::Codex => config_file::codex_held(file, text),
        _ => Ok(config_file::hermes_held(text)),
    };
    if EDITED.contains(&id) {
        return in_file(
            system,
            file,
            |text| config_file::plan_remove(id, file, Some(text), &ours),
            |text| config_file::holds_entry(id, file, text, &|_| true),
        );
    }
    let text = config_file::read(system, file).map(Option::unwrap_or_default);
    match text.and_then(|text| held(&text)) {
        Ok(Held::No) => (Seen::Nothing, Left::Nothing),
        Ok(Held::Entry(program)) if ours(program.as_deref()) => (Seen::Ours, Left::Nothing),
        Ok(Held::Entry(_)) => (Seen::OtherCopy, Left::OtherCopy),
        Ok(Held::Named) | Err(_) => (Seen::Unsure, Left::Unsure),
    }
}
