//! Runs a plan, and the work of its steps on this computer.

use std::path::{Path, PathBuf};

use toolcrab_core::fault::Fault;
use toolcrab_platform::owner_only::TEMP_SUFFIX;
use toolcrab_platform::{EntryRemoval, PermissionsReset};

use super::copies::{self, Permissions};
use super::data::Folder;
use super::facts;
use super::leftovers::{self, Fate, Leftover};
use super::plan::{Item, Keep, Note, OsEntry, Plan, Step, Work};
use super::program::{self, End, Program};
use super::quit::{self, Outside};
use crate::agents::backups::{self, LeftTemp};
use crate::agents::config_file::{self, FileError};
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
        /// The error itself, for an agent, an entry in the OS and the downloads; `None` for the other
        /// items.
        cause: Option<Cause>,
    },
}

/// The error behind a failure, for a surface that puts it into its own words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cause {
    /// An agent still has its status line and hooks ([`Error::Bridge`]) or its MCP entry.
    Agent(Error),
    /// The OS did not let an entry be read or removed, or the downloads be told or deleted.
    Os(Fault),
}

impl Outcome {
    /// Its step did not do its work, and a second run can. An item that is kept because of whose it
    /// is or may be is none: a second run would keep it too. Nor are the volumes of apps that could
    /// not be reached: those apps may stay closed for long.
    ///
    /// Decision record: `docs/adr/0138-uninstall-quits-the-app-first.md`.
    pub fn needs_another_run(&self) -> bool {
        match self {
            Outcome::Failed { .. } => true,
            Outcome::Kept(keep) => match keep {
                Keep::StillHeld | Keep::Unchecked(_) | Keep::AppRuns | Keep::StepFailed => true,
                Keep::OtherCopy
                | Keep::LineLost
                | Keep::Entry(_)
                | Keep::Shared(_)
                | Keep::NotReached(_)
                | Keep::MaybeOnlyCopy
                | Keep::Link
                | Keep::PersonsContent
                | Keep::Package
                | Keep::Unmanaged => false,
            },
            Outcome::Removed(_) | Outcome::NothingThere => false,
        }
    }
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
    /// [`Work::Volumes`].
    fn volumes(&mut self) -> Vec<(Item, Outcome)>;
    /// [`Work::OsEntry`].
    fn os_entry(&mut self, entry: OsEntry) -> Vec<(Item, Outcome)>;
    /// [`Work::Permissions`]. No item is met where the OS keeps none by app.
    fn permissions(&mut self) -> Vec<(Item, Outcome)>;
    /// [`Work::Leftovers`].
    fn leftovers(&mut self) -> Vec<(Item, Outcome)>;
    /// [`Work::Downloads`]. Never deletes a folder behind a link. No item is met where Toolcrab has no
    /// folder at all.
    fn downloads(&mut self) -> Vec<(Item, Outcome)>;
    /// [`Work::OwnFiles`]. Runs also while the app runs.
    fn own_files(&mut self) -> Vec<(Item, Outcome)>;
    /// [`Work::Program`]. No item is met for a copy that the Windows installer put there. After an
    /// `earlier_failure` in this run the program stays, as [`Keep::StepFailed`].
    fn program(&mut self, earlier_failure: bool) -> Vec<(Item, Outcome)>;
}

/// Runs the steps of `plan` in order, also after one that failed, and gives `told` the outcomes of
/// each step before the next one starts. After an app that could not be quit no step runs but
/// [`Work::OwnFiles`], which changes nothing: the items of the others are [`Keep::AppRuns`]. After an
/// outcome that [needs another run](Outcome::needs_another_run) the program is not removed.
///
/// Decision record: `docs/adr/0137-uninstall-one-plan-one-executor.md`.
/// Decision record: `docs/adr/0138-uninstall-quits-the-app-first.md`.
/// Decision record: `docs/adr/0142-uninstall-deletes-downloads-keeps-content.md`.
pub fn run(plan: &Plan, actions: &mut dyn Actions, told: &mut dyn FnMut(Item, Outcome)) {
    let mut app_runs = false;
    let mut failure = false;
    for step in &plan.steps {
        let met = match step.work {
            Work::OwnFiles => actions.own_files(),
            _ if app_runs => {
                let kept = |item| (item, Outcome::Kept(Keep::AppRuns));
                items_of(plan, step).into_iter().map(kept).collect()
            }
            Work::Agent(id) => actions.agent(id),
            Work::Backups => actions.backups(),
            Work::Quit => actions.quit(),
            Work::Volumes => actions.volumes(),
            Work::OsEntry(entry) => actions.os_entry(entry),
            Work::Permissions => actions.permissions(),
            Work::Leftovers => actions.leftovers(),
            Work::Downloads => actions.downloads(),
            Work::Program => actions.program(failure),
        };
        for (item, outcome) in met {
            failure |= outcome.needs_another_run();
            app_runs |= matches!((&item, &outcome), (Item::App, Outcome::Failed { .. }));
            told(item, outcome);
        }
    }
}

/// The items of `step` in `plan`, also those that the plan keeps of the entries in the OS, the
/// permissions, the leftovers, the downloads, Toolcrab's own files and the program.
fn items_of(plan: &Plan, step: &Step) -> Vec<Item> {
    let expected = step.items.iter().map(|(item, _)| item.clone());
    let with_kept = |of_step: fn(&Item) -> bool| {
        let kept = plan.kept.iter().map(|(item, _)| item.clone());
        expected.clone().chain(kept.filter(of_step)).collect()
    };
    match step.work {
        Work::OsEntry(entry) => vec![Item::OsEntry(entry)],
        Work::Permissions => vec![Item::Permissions],
        Work::Leftovers => with_kept(|item| matches!(item, Item::Leftover(_))),
        Work::Downloads => with_kept(|item| matches!(item, Item::Downloads(_))),
        Work::OwnFiles => with_kept(|item| matches!(item, Item::OwnFiles(_))),
        Work::Program => with_kept(|item| matches!(item, Item::Program(_))),
        Work::Agent(_) | Work::Backups | Work::Quit | Work::Volumes => expected.collect(),
    }
}

/// The [`Actions`] that change `system`, for the copy of Toolcrab whose program is `cli`. `saved` is
/// the file that keeps the user's own status line. Blocking.
#[derive(Clone, Copy)]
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
        let mut met: Vec<_> = backups::left_temps(self.os, self.system)
            .into_iter()
            .filter_map(|temp| self.temp(temp))
            .collect();
        let backups = backups::clear(self.os, self.system, self.saved, Owner::This(self.cli));
        met.extend(
            backups
                .into_iter()
                .map(|backup| (Item::Backup(backup.path), backup_outcome(backup.outcome))),
        );
        met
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

    fn volumes(&mut self) -> Vec<(Item, Outcome)> {
        let outcome = quit::volumes(self.os, self.system, self.outside, self.cli);
        vec![(Item::Volumes, outcome)]
    }

    fn os_entry(&mut self, entry: OsEntry) -> Vec<(Item, Outcome)> {
        let removal = match self.outside.program() {
            Ok(program) => self.outside.remove_entry(entry, &program),
            Err(error) => EntryRemoval::Failed(error.into()),
        };
        let by_hand = || match entry {
            OsEntry::Watcher => {
                watcher_by_hand(self.os, &self.outside.watcher_parts().unwrap_or_default())
            }
            OsEntry::Login => take_out_of("the programs that start at login"),
            OsEntry::Menu => take_out_of("your apps menu"),
        };
        vec![(Item::OsEntry(entry), entry_outcome(removal, by_hand))]
    }

    fn permissions(&mut self) -> Vec<(Item, Outcome)> {
        let outcome = match copies::permissions(self.os, self.system, self.outside, self.cli) {
            None => return Vec::new(),
            Some(Permissions::Shared(app)) => Outcome::Kept(Keep::Shared(app)),
            Some(Permissions::Ours) => match self.outside.reset_permissions() {
                PermissionsReset::Unsupported => return Vec::new(),
                PermissionsReset::Done => Outcome::Removed(Vec::new()),
                PermissionsReset::Failed(error) => Outcome::Failed {
                    why: Some(sentence(&format!("{error:#}"))),
                    by_hand: "Open System Settings -> Privacy & Security and take Toolcrab out of \
                              the lists there."
                        .into(),
                    cause: None,
                },
            },
        };
        vec![(Item::Permissions, outcome)]
    }

    fn leftovers(&mut self) -> Vec<(Item, Outcome)> {
        leftovers::leftovers(self.os, self.system, self.outside, self.cli)
            .into_iter()
            .flatten()
            .map(|Leftover { path, fate }| {
                let outcome = self.leftover(&path, fate);
                (Item::Leftover(path), outcome)
            })
            .collect()
    }

    fn downloads(&mut self) -> Vec<(Item, Outcome)> {
        let Some(data) = facts::own_data(self.outside) else {
            let outcome = Outcome::Failed {
                why: Some("their folders cannot be told.".into()),
                by_hand: "Run this again.".into(),
                cause: Some(Cause::Os(Fault::other("their folders cannot be told"))),
            };
            return vec![(Item::Downloads(None), outcome)];
        };
        if data.downloads.is_empty() && !data.own.is_empty() {
            return vec![(Item::Downloads(None), Outcome::NothingThere)];
        }
        let folders = data.downloads.into_iter();
        folders
            .map(|folder| {
                let outcome = self.download(&folder);
                (Item::Downloads(Some(folder)), outcome)
            })
            .collect()
    }

    fn own_files(&mut self) -> Vec<(Item, Outcome)> {
        let own = facts::own_data(self.outside).unwrap_or_default().own;
        let stays = |folder: Folder| {
            let outcome = Outcome::Kept(Keep::PersonsContent);
            (Item::OwnFiles(folder.path), outcome)
        };
        own.into_iter().map(stays).collect()
    }

    fn program(&mut self, earlier_failure: bool) -> Vec<(Item, Outcome)> {
        program::program(self.os, self.system, self.outside, self.cli)
            .map(|program| {
                if earlier_failure {
                    program.after_a_failure()
                } else {
                    program
                }
            })
            .into_iter()
            .map(|Program { path, end }| {
                let outcome = self.end(&path, end);
                (Item::Program(path), outcome)
            })
            .collect()
    }
}

impl Real<'_> {
    /// Removes `temp`; `None` when it is gone by itself.
    fn temp(&self, temp: LeftTemp) -> Option<(Item, Outcome)> {
        let failed = |why: &str, by_hand: String| Outcome::Failed {
            why: Some(sentence(why)),
            by_hand,
            cause: None,
        };
        Some(match temp {
            LeftTemp::File(path) => {
                let outcome = match self.system.remove_file(&path) {
                    Ok(true) => Outcome::Removed(Vec::new()),
                    Ok(false) => return None,
                    Err(error) => failed(
                        &error.to_string(),
                        "Delete it by hand: it is a copy of the program's settings.".into(),
                    ),
                };
                (Item::Temp(path), outcome)
            }
            LeftTemp::Unlisted(folder, why) => {
                let by_hand = format!(
                    "Look in this folder for files whose names end in `{TEMP_SUFFIX}` and delete \
                     them: they are copies of the program's settings."
                );
                (Item::Temp(folder), failed(&why, by_hand))
            }
        })
    }

    /// Moves `path` to the Trash, or tells why not, as a sentence.
    fn trash(&self, path: &Path) -> Result<Vec<Note>, String> {
        let trashed = self.outside.trash(path);
        trashed
            .map(|()| vec![Note::InTrash])
            .map_err(|error| sentence(&format!("{error:#}")))
    }

    /// Deletes `path`, or tells why not, as a sentence.
    fn delete(&self, path: &Path) -> Result<Vec<Note>, String> {
        let deleted = self.outside.delete(path);
        deleted
            .map(|()| Vec::new())
            .map_err(|error| sentence(&error.to_string()))
    }

    /// Removes the program at `path` as `end` says.
    fn end(&self, path: &Path, end: End) -> Outcome {
        let (done, by_hand) = match end {
            End::Trash => (self.trash(path), "move it to the Trash yourself."),
            End::Delete => (self.delete(path), "delete it yourself."),
            End::Gone => return Outcome::NothingThere,
            End::Keep(keep) => return Outcome::Kept(keep),
        };
        match done {
            Ok(notes) => Outcome::Removed(notes),
            Err(why) => Outcome::Failed {
                why: Some(why),
                by_hand: format!("Run this again, or {by_hand}"),
                cause: None,
            },
        }
    }

    fn leftover(&self, path: &Path, fate: Fate) -> Outcome {
        let done = match fate {
            Fate::Trash => self.trash(path),
            Fate::Delete => self.delete(path),
            Fate::Keep => return Outcome::Kept(Keep::MaybeOnlyCopy),
            Fate::Unknown(why) => Err(why),
        };
        match done {
            Ok(notes) => Outcome::Removed(notes),
            Err(why) => Outcome::Failed {
                why: Some(why),
                by_hand:
                    "Run this again, or delete it by hand. File managers hide it, because its \
                          name starts with a dot."
                        .into(),
                cause: None,
            },
        }
    }

    /// Deletes `folder`, one of the downloads that [`Outside::own_data`] just gave, unless it is behind
    /// a link or has no absolute path, and looks whether it is gone.
    ///
    /// Decision record: `docs/adr/0142-uninstall-deletes-downloads-keeps-content.md`.
    fn download(&self, folder: &Folder) -> Outcome {
        if folder.is_link {
            return Outcome::Kept(Keep::Link);
        }
        let is_left = || {
            facts::own_data(self.outside)
                .is_none_or(|data| data.downloads.iter().any(|left| left.path == folder.path))
        };
        let deleted = if folder.path.is_absolute() {
            self.outside.delete(&folder.path).map_err(Into::into)
        } else {
            Err(anyhow::anyhow!("this is not an absolute path"))
        };
        let error = match deleted {
            Ok(()) if is_left() => anyhow::anyhow!("it is still there"),
            Ok(()) => return Outcome::Removed(Vec::new()),
            Err(error) => error,
        };
        Outcome::Failed {
            why: Some(sentence(&error.to_string())),
            by_hand: "Run this again, or delete this folder yourself.".into(),
            cause: Some(Cause::Os(Fault::of(&error))),
        }
    }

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
                    cause: Some(Cause::Agent(Error::Bridge(error))),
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
            Ok(Entry::RemovedBesideOther) => {
                return Outcome::Removed(vec![Note::OtherCopyStays]);
            }
            Ok(Entry::NotThere) | Err(Error::NotInstalled) => return Outcome::NothingThere,
            Ok(Entry::OtherCopy) => return Outcome::Kept(Keep::OtherCopy),
            Err(error) => error,
        };
        let why = match &error {
            Error::EntryLeft(_) | Error::MayBeLeft(_) => {
                return Outcome::Failed {
                    why: None,
                    by_hand: error_text(id, &error),
                    cause: Some(Cause::Agent(error)),
                };
            }
            Error::Removal(error) => file_reason(error),
            error => sentence(&error_text(id, error)),
        };
        let configs = self.configs(id);
        let configs: Vec<String> = configs
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        let configs = if configs.is_empty() {
            format!("{}'s config file", id.agent().name)
        } else {
            configs.join(" and ")
        };
        Outcome::Failed {
            why: Some(why),
            by_hand: format!("To finish by hand, delete the `toolcrab` server in {configs}."),
            cause: Some(Cause::Agent(error)),
        }
    }

    /// The config files of `id` to name after a failed removal: those that exist, else the one it
    /// would use. Of several, only those that hold an entry the removal takes and those that cannot
    /// be read or understood now; all of them when none is such a file. Empty without a home folder.
    pub fn configs(&self, id: AgentId) -> Vec<PathBuf> {
        let mut files = id.agent().config_files(self.os, self.system);
        files.retain(|file| self.system.exists(file));
        if files.is_empty() {
            files.extend(id.agent().config_file(self.os, self.system));
        }
        if files.len() < 2 {
            return files;
        }
        let left: Vec<PathBuf> = files
            .iter()
            .filter(|file| self.may_hold_entry(id, file))
            .cloned()
            .collect();
        if left.is_empty() { files } else { left }
    }

    /// Whether `file` holds an entry of `id` that the removal takes, or cannot be read or understood.
    fn may_hold_entry(&self, id: AgentId, file: &Path) -> bool {
        let ours =
            |program: Option<&str>| Owner::This(self.cli).takes(self.os, self.system, program);
        config_file::read(self.system, file)
            .and_then(|text| {
                config_file::holds_entry(id, file, text.as_deref().unwrap_or_default(), &ours)
            })
            .unwrap_or(true)
    }
}

/// `by_hand` tells what the user can do after a failure.
fn entry_outcome(removal: EntryRemoval, by_hand: impl FnOnce() -> String) -> Outcome {
    match removal {
        EntryRemoval::Removed => Outcome::Removed(Vec::new()),
        EntryRemoval::NothingThere => Outcome::NothingThere,
        EntryRemoval::Kept(reason) => Outcome::Kept(Keep::Entry(reason)),
        EntryRemoval::Failed(error) => Outcome::Failed {
            why: Some(sentence(&format!("{error:#}"))),
            by_hand: by_hand(),
            cause: Some(Cause::Os(Fault::of(&error))),
        },
    }
}

fn take_out_of(place: &str) -> String {
    format!("Run this again, or take Toolcrab out of {place} yourself.")
}

/// What the user can do when the removal watcher with these `parts` ([`Outside::watcher_parts`])
/// could not be removed.
fn watcher_by_hand(os: Os, parts: &[PathBuf]) -> String {
    if parts.is_empty() {
        return "Run this again.".into();
    }
    let parts: Vec<String> = parts
        .iter()
        .map(|part| part.display().to_string())
        .collect();
    let links = match os {
        Os::Linux => {
            ", and the links to them in the folders `default.target.wants` and \
             `graphical-session.target.wants` beside them"
        }
        Os::Mac | Os::Windows => "",
    };
    format!(
        "Run this again, or delete what is there of these yourself and then log out: {}{links}.",
        parts.join(", ")
    )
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
            cause: None,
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
