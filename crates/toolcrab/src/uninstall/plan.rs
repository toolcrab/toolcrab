//! What an uninstall will do, from the facts alone.

use std::fmt;
use std::path::PathBuf;

use toolcrab_platform::KeptFor;

use super::copies::Permissions;
use super::data::{Folder, OwnData};
use super::facts::{EntrySeen, Facts, Left, Seen};
use super::leftovers::Fate;
use super::program::End;
use crate::agents::backups::LeftTemp;
use crate::agents::config_file::FileError;
use crate::agents::{AgentId, Os};

/// One thing an uninstall removes or keeps, and one line of its report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// The agent's status line and hooks.
    Bridge(AgentId),
    /// The agent's MCP server entry.
    Entry(AgentId),
    /// What a cut-off write left beside an agent's config file, or the folder that cannot be searched
    /// for it.
    Temp(PathBuf),
    Backup(PathBuf),
    /// The running app.
    App,
    /// The other processes of this program: the agents' MCP servers and the speech helper.
    Helpers,
    /// The volumes and output devices of other apps that Toolcrab changed.
    Volumes,
    OsEntry(OsEntry),
    /// What the user allowed the app in macOS's Privacy & Security.
    Permissions,
    /// What an update or a move of the app left at this path.
    Leftover(PathBuf),
    /// A folder of [`OwnData::downloads`](super::data::OwnData::downloads); `None` stands for all of
    /// them, when none is there or none can be told.
    Downloads(Option<Folder>),
    /// The folder at this path with Toolcrab's own files.
    OwnFiles(PathBuf),
    /// This copy of Toolcrab itself, at this path.
    Program(PathBuf),
}

/// An entry in the OS that starts Toolcrab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsEntry {
    /// The removal watcher: the job that starts the kept copy, with that copy.
    Watcher,
    /// Starts it at login.
    Login,
    /// Shows it in the user's apps menu, with its icon.
    Menu,
}

impl OsEntry {
    /// The entries that `os` can have, in the order they are removed.
    ///
    /// Decision record: `docs/adr/0138-uninstall-quits-the-app-first.md`.
    pub fn of(os: Os) -> &'static [OsEntry] {
        match os {
            Os::Linux => &[OsEntry::Watcher, OsEntry::Login, OsEntry::Menu],
            Os::Mac => &[OsEntry::Watcher, OsEntry::Login],
            Os::Windows => &[OsEntry::Login],
        }
    }
}

impl fmt::Display for Item {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Item::Bridge(id) => write!(f, "{} status line and hooks", id.agent().name),
            Item::Entry(id) => write!(f, "{} MCP server", id.agent().name),
            Item::Temp(path) => write!(f, "Unfinished copy {}", path.display()),
            Item::Backup(path) => write!(f, "Backup {}", path.display()),
            Item::App => f.write_str("Toolcrab"),
            Item::Helpers => f.write_str("Toolcrab's helper processes"),
            Item::Volumes => f.write_str("Volumes of other apps"),
            Item::OsEntry(OsEntry::Watcher) => f.write_str("Removal watcher"),
            Item::OsEntry(OsEntry::Login) => f.write_str("Login entry"),
            Item::OsEntry(OsEntry::Menu) => f.write_str("Apps menu entry and icon"),
            Item::Permissions => f.write_str("macOS permissions"),
            Item::Leftover(path) => write!(f, "Update leftover {}", path.display()),
            Item::Downloads(None) => f.write_str("Downloaded files"),
            Item::Downloads(Some(folder)) => {
                let updates = folder.holds_updates();
                let what = if updates { "updates" } else { "models" };
                write!(f, "Downloaded {what} {}", folder.path.display())?;
                match folder.bytes {
                    Some(bytes) => write!(f, " ({})", toolcrab_ui::i18n::bytes(bytes)),
                    None => Ok(()),
                }
            }
            Item::OwnFiles(path) => write!(f, "Toolcrab's own files {}", path.display()),
            Item::Program(path) => write!(f, "Program {}", path.display()),
        }
    }
}

/// How much an uninstall takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Toolcrab in other programs; the app runs on.
    Integrations,
    Everything,
}

/// Why an item stays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Keep {
    /// It belongs to another copy of Toolcrab.
    OtherCopy,
    /// A backup whose file still holds something of this copy's.
    StillHeld,
    /// A backup whose file cannot be read.
    Unchecked(FileError),
    /// A backup that may help to set the user's lost status line again.
    LineLost,
    /// An entry in the OS that is not this copy's for sure.
    Entry(KeptFor),
    /// The permissions, which the other copy of the app at this path has too.
    Shared(PathBuf),
    /// The volumes of these apps, by name, which could not be reached; every other app has its own
    /// back. Never in a plan.
    ///
    /// Decision record: `docs/adr/0138-uninstall-quits-the-app-first.md`.
    NotReached(Vec<String>),
    /// A hidden app that may be the only copy of an installed one.
    MaybeOnlyCopy,
    /// A folder with downloaded files that is behind a link.
    ///
    /// Decision record: `docs/adr/0142-uninstall-deletes-downloads-keeps-content.md`.
    Link,
    /// A folder with the person's settings and content.
    ///
    /// Decision record: `docs/adr/0142-uninstall-deletes-downloads-keeps-content.md`.
    PersonsContent,
    /// The program, which the package manager removes.
    Package,
    /// The program, which is a development build or was put there by hand.
    Unmanaged,
    /// Its step did not run, because the app could not be quit.
    AppRuns,
    /// The program, because an earlier step of the run failed. Never in a plan.
    StepFailed,
}

/// More about a removed item.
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
    /// The item is in the Trash.
    InTrash,
}

/// The steps in the order they run, and what stays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub steps: Vec<Step>,
    pub kept: Vec<(Item, Keep)>,
    /// What the removal of an [`Expect::Remove`] item is expected to tell, in the order of the
    /// report.
    pub notes: Vec<(Item, Note)>,
}

impl Plan {
    /// The notes of `item`.
    pub fn notes_of(&self, item: &Item) -> Vec<Note> {
        let of_item = self.notes.iter().filter(|(one, _)| one == item);
        of_item.map(|(_, note)| note.clone()).collect()
    }
}

/// One unit of work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub work: Work,
    /// What it is expected to do. The work may meet more items than these, for example a backup made
    /// by an earlier step.
    pub items: Vec<(Item, Expect)>,
}

/// What a step runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Work {
    /// Takes Toolcrab out of one agent, its status line and hooks before its MCP entry.
    Agent(AgentId),
    /// Removes what cut-off writes left beside the agents' config files, then the backups of the files
    /// that are clean by then.
    Backups,
    /// Quits the app, then ends the other processes of this program.
    Quit,
    /// Gives other apps the volumes back that the app left changed.
    Volumes,
    /// Removes one entry from the OS.
    OsEntry(OsEntry),
    /// Resets the permissions of the app in macOS.
    Permissions,
    /// Removes what updates left beside the app.
    Leftovers,
    /// Deletes the folders with the files that Toolcrab downloaded.
    Downloads,
    /// Tells which folders with Toolcrab's own files stay. Changes nothing.
    OwnFiles,
    /// Removes this copy of Toolcrab itself, or tells who does.
    Program,
}

/// What a step is expected to do with an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expect {
    Remove,
    NothingThere,
    /// Only the work itself can tell.
    Unsure,
    /// It cannot be removed without the agent's CLI, which was not found: only the user can.
    ByHand,
}

/// The plan for `facts`: every agent in the given order, then the backups, then for
/// [`Scope::Everything`] the quit, the volumes of other apps where they can be left changed, the
/// entries in the OS, the permissions where the OS keeps them by app, what updates left beside
/// the app, the downloaded files, the folders with Toolcrab's own files, and last the program itself.
/// Each step is there also when nothing was found for it, because the work looks again.
///
/// Decision record: `docs/adr/0137-uninstall-one-plan-one-executor.md`.
/// Decision record: `docs/adr/0138-uninstall-quits-the-app-first.md`.
/// Decision record: `docs/adr/0142-uninstall-deletes-downloads-keeps-content.md`.
pub fn plan(facts: &Facts, scope: Scope) -> Plan {
    let Plan {
        mut steps,
        mut kept,
        mut notes,
    } = agents_plan(facts);
    let temps = facts.temps.iter().map(|temp| match temp {
        LeftTemp::File(path) => (Item::Temp(path.clone()), Expect::Remove),
        LeftTemp::Unlisted(folder, _) => (Item::Temp(folder.clone()), Expect::Unsure),
    });
    let mut items: Vec<_> = temps.collect();
    for backup in &facts.backups {
        let item = Item::Backup(backup.path.clone());
        match backup.left {
            Left::Nothing => items.push((item, Expect::Remove)),
            Left::Unsure => items.push((item, Expect::Unsure)),
            Left::OtherCopy => kept.push((item, Keep::OtherCopy)),
            Left::LineLost => kept.push((item, Keep::LineLost)),
        }
    }
    steps.push(Step {
        work: Work::Backups,
        items,
    });
    if scope == Scope::Everything {
        let running = [
            (Item::App, facts.running.app),
            (Item::Helpers, facts.running.helpers),
        ];
        steps.push(Step {
            work: Work::Quit,
            items: expected(running, &mut kept),
        });
        if let Some(volumes) = facts.volumes {
            steps.push(Step {
                work: Work::Volumes,
                items: expected([(Item::Volumes, volumes)], &mut kept),
            });
        }
        for (entry, seen) in &facts.entries {
            steps.push(entry_step(*entry, seen, &mut kept));
        }
        if let Some(permissions) = &facts.permissions {
            let mut items = Vec::new();
            match permissions {
                Permissions::Ours => items.push((Item::Permissions, Expect::Remove)),
                Permissions::Shared(app) => {
                    kept.push((Item::Permissions, Keep::Shared(app.clone())));
                }
            }
            steps.push(Step {
                work: Work::Permissions,
                items,
            });
        }
        if let Some(leftovers) = &facts.leftovers {
            let mut items = Vec::new();
            for leftover in leftovers {
                let item = Item::Leftover(leftover.path.clone());
                match leftover.fate {
                    Fate::Trash => {
                        notes.push((item.clone(), Note::InTrash));
                        items.push((item, Expect::Remove));
                    }
                    Fate::Delete => items.push((item, Expect::Remove)),
                    Fate::Keep => kept.push((item, Keep::MaybeOnlyCopy)),
                    Fate::Unknown(_) => items.push((item, Expect::Unsure)),
                }
            }
            steps.push(Step {
                work: Work::Leftovers,
                items,
            });
        }
        if let Some(data) = &facts.own_data {
            steps.push(downloads_step(data, &mut kept));
            let own = data.own.iter();
            kept.extend(own.map(|folder| {
                let item = Item::OwnFiles(folder.path.clone());
                (item, Keep::PersonsContent)
            }));
            steps.push(Step {
                work: Work::OwnFiles,
                items: Vec::new(),
            });
        }
        if let Some(program) = &facts.program {
            let item = Item::Program(program.path.clone());
            let mut items = Vec::new();
            match &program.end {
                End::Trash => {
                    notes.push((item.clone(), Note::InTrash));
                    items.push((item, Expect::Remove));
                }
                End::Delete => items.push((item, Expect::Remove)),
                End::Gone => items.push((item, Expect::NothingThere)),
                End::Keep(keep) => kept.push((item, keep.clone())),
            }
            steps.push(Step {
                work: Work::Program,
                items,
            });
        }
    }
    Plan { steps, kept, notes }
}

/// The plan for `facts` when the program is already gone: every agent in the given order, then the
/// entry that starts Toolcrab at login, then the downloaded files. Nothing else that `facts` tell of
/// is in it.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
/// Decision record: `docs/adr/0142-uninstall-deletes-downloads-keeps-content.md`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn plan_after_removal(facts: &Facts) -> Plan {
    let mut plan = agents_plan(facts);
    let entries = facts.entries.iter();
    for (entry, seen) in entries.filter(|(entry, _)| *entry == OsEntry::Login) {
        plan.steps.push(entry_step(*entry, seen, &mut plan.kept));
    }
    if let Some(data) = &facts.own_data {
        plan.steps.push(downloads_step(data, &mut plan.kept));
    }
    plan
}

/// The step for the downloads of `data`; those behind a link go to `kept`.
fn downloads_step(data: &OwnData, kept: &mut Vec<(Item, Keep)>) -> Step {
    let mut items = Vec::new();
    for folder in &data.downloads {
        let item = Item::Downloads(Some(folder.clone()));
        if folder.is_link {
            kept.push((item, Keep::Link));
        } else {
            items.push((item, Expect::Remove));
        }
    }
    if data.downloads.is_empty() && !data.own.is_empty() {
        items.push((Item::Downloads(None), Expect::NothingThere));
    }
    Step {
        work: Work::Downloads,
        items,
    }
}

/// The part of a plan that takes Toolcrab out of the agents.
fn agents_plan(facts: &Facts) -> Plan {
    let mut kept = Vec::new();
    let mut steps = Vec::new();
    for agent in &facts.agents {
        let bridge = agent.bridge.map(|seen| (Item::Bridge(agent.id), seen));
        let entry = (Item::Entry(agent.id), agent.entry);
        steps.push(Step {
            work: Work::Agent(agent.id),
            items: expected(bridge.into_iter().chain([entry]), &mut kept),
        });
    }
    let agents = facts.agents.iter();
    let notes = agents.flat_map(|agent| agent.notes.clone()).collect();
    Plan { steps, kept, notes }
}

/// The step for `entry`; one that is not to be removed goes to `kept`.
fn entry_step(entry: OsEntry, seen: &EntrySeen, kept: &mut Vec<(Item, Keep)>) -> Step {
    let item = Item::OsEntry(entry);
    let mut items = Vec::new();
    match seen {
        EntrySeen::Ours => items.push((item, Expect::Remove)),
        EntrySeen::Nothing => items.push((item, Expect::NothingThere)),
        EntrySeen::Unsure => items.push((item, Expect::Unsure)),
        EntrySeen::Kept(reason) => kept.push((item, Keep::Entry(reason.clone()))),
    }
    Step {
        work: Work::OsEntry(entry),
        items,
    }
}

/// What a step will do with the items of `found`; those of another copy go to `kept`.
fn expected(
    found: impl IntoIterator<Item = (Item, Seen)>,
    kept: &mut Vec<(Item, Keep)>,
) -> Vec<(Item, Expect)> {
    let mut items = Vec::new();
    for (item, seen) in found {
        match seen {
            Seen::Ours => items.push((item, Expect::Remove)),
            Seen::Nothing => items.push((item, Expect::NothingThere)),
            Seen::Unsure => items.push((item, Expect::Unsure)),
            Seen::ByHand => items.push((item, Expect::ByHand)),
            Seen::OtherCopy => kept.push((item, Keep::OtherCopy)),
        }
    }
    items
}
