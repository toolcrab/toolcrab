//! What an uninstall will do, from the facts alone.

use std::fmt;
use std::path::PathBuf;

use toolcrab_platform::KeptFor;

use super::facts::{EntrySeen, Facts, Left, Seen};
use crate::agents::config_file::FileError;
use crate::agents::{AgentId, Os};

/// One thing an uninstall removes or keeps, and one line of its report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// The agent's status line and hooks.
    Bridge(AgentId),
    /// The agent's MCP server entry.
    Entry(AgentId),
    Backup(PathBuf),
    /// The running app.
    App,
    /// The other processes of this program: the agents' MCP servers and the speech helper.
    Helpers,
    OsEntry(OsEntry),
}

/// An entry in the OS that starts Toolcrab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsEntry {
    /// Starts it at login.
    Login,
    /// Shows it in the user's apps menu, with its icon.
    Menu,
}

impl OsEntry {
    /// The entries that `os` can have, in the order they are removed.
    pub fn of(os: Os) -> &'static [OsEntry] {
        match os {
            Os::Linux => &[OsEntry::Login, OsEntry::Menu],
            Os::Mac | Os::Windows => &[OsEntry::Login],
        }
    }
}

impl fmt::Display for Item {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Item::Bridge(id) => write!(f, "{} status line and hooks", id.agent().name),
            Item::Entry(id) => write!(f, "{} MCP server", id.agent().name),
            Item::Backup(path) => write!(f, "Backup {}", path.display()),
            Item::App => f.write_str("Toolcrab"),
            Item::Helpers => f.write_str("Toolcrab's helper processes"),
            Item::OsEntry(OsEntry::Login) => f.write_str("Login entry"),
            Item::OsEntry(OsEntry::Menu) => f.write_str("Apps menu entry and icon"),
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
    /// Its step did not run, because the app could not be quit.
    AppRuns,
}

/// The steps in the order they run, and what stays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub steps: Vec<Step>,
    pub kept: Vec<(Item, Keep)>,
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
    /// Removes the backups of the files that are clean by then.
    Backups,
    /// Quits the app, then ends the other processes of this program.
    Quit,
    /// Removes one entry from the OS.
    OsEntry(OsEntry),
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
/// [`Scope::Everything`] the quit and the entries in the OS. Each step is there also when nothing was found for it, because
/// the work looks again.
///
/// Decision record: `docs/adr/0137-uninstall-one-plan-one-executor.md`.
/// Decision record: `docs/adr/0138-uninstall-quits-the-app-first.md`.
pub fn plan(facts: &Facts, scope: Scope) -> Plan {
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
    let mut items = Vec::new();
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
        for (entry, seen) in &facts.entries {
            let item = Item::OsEntry(*entry);
            let mut items = Vec::new();
            match seen {
                EntrySeen::Ours => items.push((item, Expect::Remove)),
                EntrySeen::Nothing => items.push((item, Expect::NothingThere)),
                EntrySeen::Unsure => items.push((item, Expect::Unsure)),
                EntrySeen::Kept(reason) => kept.push((item, Keep::Entry(reason.clone()))),
            }
            steps.push(Step {
                work: Work::OsEntry(*entry),
                items,
            });
        }
    }
    Plan { steps, kept }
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
