//! Runs a plan, and the work of its steps on this computer.

use std::path::{Path, PathBuf};

use toolcrab_platform::EntryRemoval;

use super::plan::{Item, Keep, OsEntry, Plan, Step, Work};
use super::quit::{self, Outside};
use crate::agents::backups;
use crate::agents::config_file::FileError;
use crate::agents::connect::{self, Disconnected, Entry, Error, Owner};
use crate::agents::detect::Detection;
use crate::agents::status_bridge::{self, HOOK_ARG, Line, Removed, STATUS_LINE_ARG, Unreadable};
use crate::agents::{AgentId, Os, System};
use crate::settings_window::agent_rows::{error_text, file_reason};

/// What became of an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// It is gone, with what else there is to tell.
    Removed(Vec<Note>),
    NothingThere,
    Kept(Keep),
    /// It is still there, or may be.
    Failed {
        /// The error as sentences; `None` when only the user can remove the item.
        why: Option<String>,
        /// What the user has to do, as sentences.
        by_hand: String,
    },
}

/// More about a removed status line and hooks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// The user's earlier status line is set again.
    LineBack,
    /// The user's earlier status line could not be read. What was kept is in `kept`; `settings` is
    /// the file to set it in.
    LineLost {
        why: FileError,
        kept: PathBuf,
        settings: String,
    },
    /// What another copy of Toolcrab added stays.
    OtherCopyStays,
}

/// The work of each kind of step. Each call gives the outcome of every item it met, may be repeated,
/// and tells a failure as an outcome.
pub trait Actions {
    /// [`Work::Agent`].
    fn agent(&mut self, id: AgentId) -> Vec<(Item, Outcome)>;
    /// [`Work::Backups`].
    fn backups(&mut self) -> Vec<(Item, Outcome)>;
    /// [`Work::Quit`]. An app that still runs is the only item met: its helpers are left alone.
    fn quit(&mut self) -> Vec<(Item, Outcome)>;
    /// [`Work::OsEntry`].
    fn os_entry(&mut self, entry: OsEntry) -> Vec<(Item, Outcome)>;
}

/// Runs the steps of `plan` in order, also after one that failed, and gives the outcomes in that
/// order. After an app that could not be quit no step runs: its items are [`Keep::AppRuns`].
///
/// Decision record: `docs/adr/0138-uninstall-quits-the-app-first.md`.
pub fn run(plan: &Plan, actions: &mut dyn Actions) -> Vec<(Item, Outcome)> {
    let mut results = Vec::new();
    let mut app_runs = false;
    for step in &plan.steps {
        if app_runs {
            let kept = |item| (item, Outcome::Kept(Keep::AppRuns));
            results.extend(items_of(step).into_iter().map(kept));
            continue;
        }
        let met = match step.work {
            Work::Agent(id) => actions.agent(id),
            Work::Backups => actions.backups(),
            Work::Quit => actions.quit(),
            Work::OsEntry(entry) => actions.os_entry(entry),
        };
        app_runs = met
            .iter()
            .any(|met| matches!(met, (Item::App, Outcome::Failed { .. })));
        results.extend(met);
    }
    results
}

/// The items of `step`, an entry in the OS also when the plan keeps it.
fn items_of(step: &Step) -> Vec<Item> {
    match step.work {
        Work::OsEntry(entry) => vec![Item::OsEntry(entry)],
        Work::Agent(_) | Work::Backups | Work::Quit => {
            step.items.iter().map(|(item, _)| item.clone()).collect()
        }
    }
}

/// The [`Actions`] that change `system`, for the copy of Toolcrab whose program is `cli`. `saved` is
/// the file that keeps the user's own status line. Blocking.
pub struct Real<'a> {
    pub os: Os,
    pub system: &'a dyn System,
    pub detections: &'a [Detection],
    pub cli: &'a Path,
    pub saved: &'a Path,
    pub outside: &'a dyn Outside,
}

impl Actions for Real<'_> {
    fn agent(&mut self, id: AgentId) -> Vec<(Item, Outcome)> {
        self.detections
            .iter()
            .filter(|detection| detection.id == id)
            .flat_map(|detection| {
                connect::disconnect_each(
                    self.os,
                    self.system,
                    std::slice::from_ref(detection),
                    self.cli,
                    self.saved,
                    Unreadable::Drop,
                )
            })
            .flat_map(|result| self.disconnected(result))
            .collect()
    }

    fn backups(&mut self) -> Vec<(Item, Outcome)> {
        backups::clear(self.os, self.system, self.saved, Owner::This(self.cli))
            .into_iter()
            .map(|backup| (Item::Backup(backup.path), backup_outcome(backup.outcome)))
            .collect()
    }

    fn quit(&mut self) -> Vec<(Item, Outcome)> {
        let app = quit::app(self.outside);
        let still_runs = matches!(app, Outcome::Failed { .. });
        let mut met = vec![(Item::App, app)];
        if !still_runs {
            let helpers = quit::helpers(self.os, self.system, self.outside, self.cli);
            met.push((Item::Helpers, helpers));
        }
        met
    }

    fn os_entry(&mut self, entry: OsEntry) -> Vec<(Item, Outcome)> {
        let removal = match self.outside.program() {
            Ok(program) => self.outside.remove_entry(entry, &program),
            Err(error) => EntryRemoval::Failed(error.into()),
        };
        vec![(Item::OsEntry(entry), entry_outcome(entry, removal))]
    }
}

impl Real<'_> {
    fn disconnected(&self, result: Disconnected) -> Vec<(Item, Outcome)> {
        let id = result.id;
        let bridge = result
            .bridge
            .map(|bridge| (Item::Bridge(id), self.bridge(bridge)));
        let entry = (Item::Entry(id), self.entry(id, result.entry));
        bridge.into_iter().chain([entry]).collect()
    }

    fn bridge(&self, result: Result<Removed, FileError>) -> Outcome {
        let settings = || {
            shown(
                status_bridge::settings_file(self.os, self.system),
                "Claude Code's settings.json",
            )
        };
        let removed = match result {
            Ok(removed) => removed,
            Err(error) => {
                return Outcome::Failed {
                    why: Some(file_reason(&error)),
                    by_hand: format!(
                        "To finish by hand, open {} and delete `statusLine` when its command is \
                         Toolcrab's (it ends in `{STATUS_LINE_ARG}`), and under `hooks` every hook \
                         whose command ends in `{HOOK_ARG}`.",
                        settings()
                    ),
                };
            }
        };
        let line = match removed.line {
            Line::NotThere if !removed.hooks && removed.other_copy => {
                return Outcome::Kept(Keep::OtherCopy);
            }
            Line::NotThere if !removed.hooks => return Outcome::NothingThere,
            Line::NotThere | Line::Removed => None,
            Line::PutBack => Some(Note::LineBack),
            Line::Dropped { kept, why } => Some(Note::LineLost {
                why,
                kept,
                settings: settings(),
            }),
        };
        let other_copy = removed.other_copy.then_some(Note::OtherCopyStays);
        Outcome::Removed(line.into_iter().chain(other_copy).collect())
    }

    fn entry(&self, id: AgentId, result: Result<Entry, Error>) -> Outcome {
        let error = match result {
            Ok(Entry::Removed) => return Outcome::Removed(Vec::new()),
            Ok(Entry::NotThere) | Err(Error::NotInstalled) => return Outcome::NothingThere,
            Ok(Entry::OtherCopy) => return Outcome::Kept(Keep::OtherCopy),
            Err(error) => error,
        };
        let why = match &error {
            Error::EntryLeft(_) | Error::MayBeLeft(_) => {
                return Outcome::Failed {
                    why: None,
                    by_hand: error_text(&error),
                };
            }
            Error::Removal(error) => file_reason(error),
            error => sentence(&error_text(error)),
        };
        Outcome::Failed {
            why: Some(why),
            by_hand: format!(
                "To finish by hand, delete the `toolcrab` server in {}.",
                self.configs(id)
            ),
        }
    }

    /// The config files of `id` that exist, else the one it would use.
    fn configs(&self, id: AgentId) -> String {
        let there: Vec<String> = id
            .agent()
            .config_files(self.os, self.system)
            .iter()
            .filter(|path| self.system.exists(path))
            .map(|path| path.display().to_string())
            .collect();
        if there.is_empty() {
            shown(
                id.agent().config_file(self.os, self.system),
                "the agent's config file",
            )
        } else {
            there.join(" and ")
        }
    }
}

fn entry_outcome(entry: OsEntry, removal: EntryRemoval) -> Outcome {
    match removal {
        EntryRemoval::Removed => Outcome::Removed(Vec::new()),
        EntryRemoval::NothingThere => Outcome::NothingThere,
        EntryRemoval::Kept(reason) => Outcome::Kept(Keep::Entry(reason)),
        EntryRemoval::Failed(error) => {
            let place = match entry {
                OsEntry::Login => "the programs that start at login",
                OsEntry::Menu => "your apps menu",
            };
            Outcome::Failed {
                why: Some(sentence(&format!("{error:#}"))),
                by_hand: format!("Run this again, or take Toolcrab out of {place} yourself."),
            }
        }
    }
}

fn backup_outcome(outcome: backups::Outcome) -> Outcome {
    match outcome {
        backups::Outcome::Removed => Outcome::Removed(Vec::new()),
        backups::Outcome::OtherCopy => Outcome::Kept(Keep::OtherCopy),
        backups::Outcome::StillHeld => Outcome::Kept(Keep::StillHeld),
        backups::Outcome::Unchecked(error) => Outcome::Kept(Keep::Unchecked(error)),
        backups::Outcome::LineLost => Outcome::Kept(Keep::LineLost),
        backups::Outcome::Failed(reason) => Outcome::Failed {
            why: Some(sentence(&reason)),
            by_hand: "Delete it by hand: it is a copy of the program's settings.".into(),
        },
    }
}

/// `text` ending in one full stop.
pub(super) fn sentence(text: &str) -> String {
    format!("{}.", text.trim_end_matches('.'))
}

fn shown(path: Option<PathBuf>, unknown: &str) -> String {
    path.map_or_else(|| unknown.into(), |path| path.display().to_string())
}
