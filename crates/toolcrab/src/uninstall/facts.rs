//! What is on this computer before an uninstall: the only part of the plan that reads anything.

use std::path::{Path, PathBuf};

use toolcrab_platform::{KeptFor, kept_for};

use super::copies::Permissions;
use super::data::OwnData;
use super::leftovers::Leftover;
use super::plan::{Item, Note, OsEntry};
use super::program::Program;
use super::quit::Outside;
use crate::agents::backups::{self, EDITED, LeftTemp};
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
    /// What cut-off writes left beside the agents' config files.
    pub temps: Vec<LeftTemp>,
    /// The backups that exist.
    pub backups: Vec<BackupFact>,
    /// Only looked at when the uninstall quits the app.
    pub running: Running,
    /// Whether volumes of other apps are left changed; `None` on an OS that keeps none, and when the
    /// uninstall does not quit the app.
    pub volumes: Option<Seen>,
    /// Every entry this build can have on this OS; empty when they were not looked at.
    pub entries: Vec<(OsEntry, EntrySeen)>,
    /// Whose the permissions in macOS are; `None` where there are none to reset, and when the
    /// uninstall does not quit the app.
    pub permissions: Option<Permissions>,
    /// What updates left beside the app; `None` for a copy that has no such files, and when the
    /// uninstall does not quit the app.
    pub leftovers: Option<Vec<Leftover>>,
    /// The folders with Toolcrab's own files; `None` when their paths cannot be told, and when they
    /// were not looked at. It may also be `None` when they hold no download to delete.
    pub own_data: Option<OwnData>,
    /// This copy of Toolcrab itself; `None` for one that the Windows installer put there, and when
    /// the uninstall does not quit the app.
    pub program: Option<Program>,
}

/// What an entry in the OS starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntrySeen {
    /// There is no entry, and no icon of one.
    Nothing,
    /// This program, or one that is gone. Also an icon without its entry.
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
    /// What the removal of the parts that are [`Seen::Ours`] will tell besides.
    pub notes: Vec<(Item, Note)>,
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
    /// Something is there or may be, but the removal will leave it: the agent's CLI was not found, and
    /// the config file does not tell whose it is.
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

/// Reads the config files of `detections` and looks for backups and temp files, for the copy of Toolcrab whose
/// program is `cli`. `saved` is the file that keeps the user's own status line. Runs no agent and
/// changes nothing. Leaves [`Facts::running`], [`Facts::volumes`], [`Facts::entries`],
/// [`Facts::permissions`], [`Facts::leftovers`], [`Facts::own_data`] and [`Facts::program`] at their
/// defaults. Blocking.
pub fn look(
    os: Os,
    system: &dyn System,
    detections: &[Detection],
    cli: &Path,
    saved: &Path,
) -> Facts {
    let line = status_bridge::kept_line(system, saved);
    let (bridge, settings_left, bridge_notes) = bridge(os, system, cli, saved, &line);
    let agents: Vec<AgentFacts> = detections
        .iter()
        .map(|detection| {
            let id = detection.id;
            let bridged = id == AgentId::ClaudeCode;
            let (entry, entry_note) = entry(os, system, detection, cli);
            let of_bridge = bridge_notes.iter().filter(|_| bridged);
            let of_bridge = of_bridge.map(|note| (Item::Bridge(id), note.clone()));
            let of_entry = entry_note.map(|note| (Item::Entry(id), note));
            AgentFacts {
                id,
                bridge: bridged.then_some(bridge),
                entry,
                notes: of_bridge.chain(of_entry).collect(),
            }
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
        .map(|(file, left)| BackupFact {
            path: config_file::backup_path(&file),
            left,
        })
        .filter(|backup| system.exists(&backup.path))
        .collect();
    Facts {
        agents,
        temps: backups::left_temps(os, system),
        backups,
        running: Running::default(),
        volumes: None,
        entries: Vec::new(),
        permissions: None,
        leftovers: None,
        own_data: None,
        program: None,
    }
}

/// The folders with Toolcrab's own files; `None`, with a line in the log, when their paths cannot be
/// told. Changes nothing. Blocking.
///
/// Decision record: `docs/adr/0142-uninstall-deletes-downloads-keeps-content.md`.
pub fn own_data(outside: &dyn Outside) -> Option<OwnData> {
    outside
        .own_data()
        .inspect_err(|error| log::warn!("Toolcrab's own folders cannot be told: {error:#}"))
        .ok()
}

/// Reads the entries that `os` can have, the watcher only where this build has one. Changes
/// nothing. Blocking.
pub fn os_entries(os: Os, outside: &dyn Outside) -> Vec<(OsEntry, EntrySeen)> {
    let seen = |entry| {
        let (Ok(program), Ok(named)) = (outside.program(), outside.entry_program(entry)) else {
            return EntrySeen::Unsure;
        };
        let Some(named) = named else {
            return match entry {
                OsEntry::Watcher | OsEntry::Login => EntrySeen::Nothing,
                OsEntry::Menu => match outside.menu_icon_there() {
                    Ok(true) => EntrySeen::Ours,
                    Ok(false) => EntrySeen::Nothing,
                    Err(_) => EntrySeen::Unsure,
                },
            };
        };
        kept_for(&named, &program, |path| std::fs::canonicalize(path))
            .map_or(EntrySeen::Ours, EntrySeen::Kept)
    };
    let has = |entry: &&OsEntry| **entry != OsEntry::Watcher || outside.watcher_parts().is_some();
    let entries = OsEntry::of(os).iter().filter(has);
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

/// The status line and hooks in Claude Code's settings, with the user's own `line` of the file
/// `saved` to put back, and what their removal will tell.
fn bridge(
    os: Os,
    system: &dyn System,
    cli: &Path,
    saved: &Path,
    line: &Result<Option<String>, FileError>,
) -> (Seen, Left, Vec<Note>) {
    let ours = |program: Option<&str>| Owner::This(cli).takes(os, system, program);
    let Some(file) = status_bridge::settings_file(os, system) else {
        return (Seen::Unsure, Left::Unsure, Vec::new());
    };
    let own = line.as_ref().ok().and_then(|line| line.as_deref());
    let without = |text, own| status_bridge::plan_remove(&file, Some(text), own, &ours);
    let (seen, left) = in_file(
        system,
        &file,
        |text| without(text, own),
        |text| status_bridge::holds(&file, text, &|_| true),
    );
    if seen != Seen::Ours {
        return (seen, left, Vec::new());
    }
    let line_goes = config_file::read(system, &file)
        .ok()
        .flatten()
        .is_some_and(|text| without(text.clone(), Some("null")) != without(text, None));
    let of_line = match line {
        _ if !line_goes => None,
        Ok(own) => own.is_some().then_some(Note::LineBack),
        Err(why) => Some(Note::LineLost {
            why: why.clone(),
            kept: saved.into(),
            settings: file.display().to_string(),
        }),
    };
    let notes = of_line.into_iter().chain(beside(left)).collect();
    (seen, left, notes)
}

/// What the removal of this copy's part tells of the `left` one.
fn beside(left: Left) -> Option<Note> {
    (left == Left::OtherCopy).then_some(Note::OtherCopyStays)
}

/// The MCP entry of `detection`'s agent, as far as its config files tell what the removal finds, and
/// what the removal of a [`Seen::Ours`] will tell besides.
///
/// Decision record: `docs/adr/0137-uninstall-one-plan-one-executor.md`.
fn entry(os: Os, system: &dyn System, detection: &Detection, cli: &Path) -> (Seen, Option<Note>) {
    let id = detection.id;
    let files = id.agent().config_files(os, system);
    let found: Vec<(Seen, Left)> = files
        .iter()
        .map(|file| entry_in(os, system, id, file, cli))
        .collect();
    let seen = found.iter().map(|(seen, _)| *seen).max();
    let seen = match (&detection.program, seen.unwrap_or(Seen::Unsure)) {
        (_, seen) if id.agent().route != Route::Cli => seen,
        (Some(_), _) if connect::cli_may_differ(os, system, id) => Seen::Unsure,
        (None, Seen::Ours | Seen::Unsure) if !EDITED.contains(&id) => Seen::ByHand,
        (_, seen) => seen,
    };
    let kept = found.iter().find_map(|(_, left)| beside(*left));
    (seen, kept.filter(|_| seen == Seen::Ours))
}

/// The MCP entry in the config `file` of `id`, and what a removal leaves there.
fn entry_in(os: Os, system: &dyn System, id: AgentId, file: &Path, cli: &Path) -> (Seen, Left) {
    let ours = |program: Option<&str>| Owner::This(cli).takes(os, system, program);
    if id == AgentId::Codex && connect::names_no_program(system, file) == Ok(true) {
        return (Seen::ByHand, Left::Unsure);
    }
    if EDITED.contains(&id) {
        let places = || config_file::removal_places(os, system, id);
        return in_file(
            system,
            file,
            |text| config_file::plan_remove_at(id, file, Some(text), &places()?, &ours),
            |text| config_file::holds_entry_at(id, file, text, &places()?, &|_| true),
        );
    }
    let text = config_file::read(system, file).map(Option::unwrap_or_default);
    match text.map(|text| config_file::hermes_held(&text)) {
        Ok(Held::No) => (Seen::Nothing, Left::Nothing),
        Ok(Held::Entry(_) | Held::Named) | Err(_) => (Seen::Unsure, Left::Unsure),
    }
}
