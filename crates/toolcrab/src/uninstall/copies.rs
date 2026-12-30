//! Other copies of the macOS app on this computer, and what they mean for the permissions of this one.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use toolcrab_platform::{APP_ID, EntryProgram, bundle_of};

use super::plan::OsEntry;
use super::quit::{Outside, SPEECH_HELPER};
use crate::agents::backups::EDITED;
use crate::agents::{AGENTS, Os, System, config_file, status_bridge};

/// Whose the permissions are that the user gave Toolcrab in macOS's Privacy & Security.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Permissions {
    /// No other copy of the app was found.
    Ours,
    /// The other copy of the app at this path has the same bundle id, and so the same permissions.
    Shared(PathBuf),
}

/// Whose the permissions of the app are that has the program `cli`; `None` on an `os` that keeps
/// none by app, and for a program outside an app bundle. Changes nothing. Blocking.
///
/// Decision record: `docs/adr/0138-uninstall-quits-the-app-first.md`.
pub fn permissions(
    os: Os,
    system: &dyn System,
    outside: &dyn Outside,
    cli: &Path,
) -> Option<Permissions> {
    if os != Os::Mac {
        return None;
    }
    let own = bundle_of(cli)?;
    let program = cli.file_name()?;
    let installed = outside
        .app_folders()
        .into_iter()
        .flat_map(|folder| system.folders(&folder))
        .map(|app| app.join("Contents").join("MacOS").join(program));
    let running = outside.processes().into_iter().flatten();
    let running = running.filter_map(|process| process.path.map(PathBuf::from));
    let at_login = match outside.entry_program(OsEntry::Login) {
        Ok(Some(EntryProgram::Path(path))) => Some(path),
        Ok(_) | Err(_) => None,
    };
    let ours = |path: &PathBuf| {
        let name = path.file_name();
        name == Some(program) || name.is_some_and(|name| name == SPEECH_HELPER)
    };
    let other = installed
        .chain(running)
        .chain(named_by_agents(os, system))
        .chain(at_login)
        .filter(ours)
        .filter_map(|path| bundle_of(&path))
        .find(|app| {
            system.exists(&app.join("Contents").join("MacOS").join(program))
                && !same_place(app, &own)
                && outside.bundle_id(app).is_none_or(|id| id == APP_ID)
        });
    Some(other.map_or(Permissions::Ours, Permissions::Shared))
}

/// The programs that Toolcrab's entries, status line and hooks run in the agents' config files that
/// can be read, of every copy.
fn named_by_agents(os: Os, system: &dyn System) -> Vec<PathBuf> {
    let named = RefCell::new(Vec::new());
    let note = |program: Option<&str>| {
        named.borrow_mut().extend(program.map(PathBuf::from));
        false
    };
    let read = |file: &Path| config_file::read(system, file).ok().flatten();
    for agent in AGENTS.iter().filter(|agent| EDITED.contains(&agent.id)) {
        let Ok(places) = config_file::removal_places(os, system, agent.id) else {
            continue;
        };
        for file in agent.config_files(os, system) {
            if let Some(text) = read(&file) {
                let _ = config_file::holds_entry_at(agent.id, &file, &text, &places, &note);
            }
        }
    }
    if let Some(file) = status_bridge::settings_file(os, system)
        && let Some(text) = read(&file)
    {
        let _ = status_bridge::holds(&file, &text, &note);
    }
    named.into_inner()
}

/// Whether two paths lead to the same folder, also through a link.
fn same_place(a: &Path, b: &Path) -> bool {
    let real = |path: &Path| std::fs::canonicalize(path).ok();
    a == b || real(a).is_some_and(|a| Some(a) == real(b))
}
