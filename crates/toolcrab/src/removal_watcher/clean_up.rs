//! What the watcher removes after a click on **Remove**: a run of the uninstall without the steps
//! for a program that is there ([`uninstall::after_removal`]), told as data that a window can put
//! into its own words.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use toolcrab_platform::KeptFor;
use toolcrab_platform::removal_watch::Permit;

use crate::agents::connect::{Error, Problem, RunError};
use crate::agents::{AgentId, Os, RealSystem, detect, status_bridge};
use crate::settings_window::agents_page::cli_path;
use crate::uninstall::{self, Cause, Downloads, Item, Keep, Note, OsEntry, Outcome, Outside, Real};

/// What became of one thing that Toolcrab left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub what: What,
    pub became: Became,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    /// The agent's status line and hooks.
    Bridge(AgentId),
    /// The agent's MCP server entry.
    Entry(AgentId),
    StartAtLogin,
    /// The folder with the downloaded models.
    Models,
    /// The folder with the downloaded updates.
    Updates,
    /// Both of these, when none is there or none can be told.
    Downloads,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Became {
    /// It is gone, with what else there is to tell: never [`Note::InTrash`].
    Removed(Vec<Note>),
    NothingThere,
    Kept(Kept),
    /// It is still there, or may be.
    Failed {
        cause: Cause,
        /// The config files of the agent to look in: of several, only those that hold it or cannot
        /// be read. For downloads the folder itself. Empty for the start at login, without a home
        /// folder and for [`What::Downloads`].
        files: Vec<PathBuf>,
    },
}

/// Why something stays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    /// Another copy of Toolcrab, which exists, added it to the agent.
    OtherCopy,
    /// The start at login is not the removed program's for sure.
    Login(KeptFor),
    /// This folder with downloads is behind a link.
    Link(PathBuf),
}

impl Line {
    /// `None` for what the clean-up never does. `files` gives the files of [`Became::Failed`] but for
    /// downloads.
    fn of(item: &Item, outcome: Outcome, files: impl FnOnce(What) -> Vec<PathBuf>) -> Option<Self> {
        let what = match item {
            Item::Bridge(id) => What::Bridge(*id),
            Item::Entry(id) => What::Entry(*id),
            Item::OsEntry(OsEntry::Login) => What::StartAtLogin,
            Item::Downloads(None) => What::Downloads,
            Item::Downloads(Some(folder)) if folder.holds_updates() => What::Updates,
            Item::Downloads(Some(_)) => What::Models,
            Item::OsEntry(OsEntry::Watcher | OsEntry::Menu)
            | Item::Temp(_)
            | Item::Backup(_)
            | Item::App
            | Item::Helpers
            | Item::Volumes
            | Item::Permissions
            | Item::Leftover(_)
            | Item::OwnFiles(_)
            | Item::Program(_) => return None,
        };
        let folder = match item {
            Item::Downloads(Some(folder)) => Some(folder.path.clone()),
            _ => None,
        };
        let became = match outcome {
            Outcome::Removed(notes) => Became::Removed(notes),
            Outcome::NothingThere => Became::NothingThere,
            Outcome::Kept(Keep::OtherCopy) => Became::Kept(Kept::OtherCopy),
            Outcome::Kept(Keep::Entry(why)) => Became::Kept(Kept::Login(why)),
            Outcome::Kept(Keep::Link) => Became::Kept(Kept::Link(folder?)),
            Outcome::Kept(_) => return None,
            Outcome::Failed { cause, .. } => Became::Failed {
                cause: cause?,
                files: folder.map_or_else(|| files(what), |folder| vec![folder]),
            },
        };
        Some(Line { what, became })
    }

    /// What the log keeps of a thing that failed or was not wholly put back: the cause with the
    /// file and the detail of the system. Never what an agent's own program said.
    fn for_log(&self) -> Option<String> {
        match &self.became {
            Became::Failed { cause, .. } => Some(match cause {
                Cause::Os(fault) => fault.reason.clone(),
                Cause::Agent(error) => without_agents_words(error),
            }),
            Became::Removed(notes) => notes.iter().find_map(|note| match note {
                Note::LineLost { why, .. } => {
                    Some(format!("the user's status line is not back: {why}"))
                }
                Note::LineBack | Note::OtherCopyStays | Note::InTrash => None,
            }),
            Became::NothingThere | Became::Kept(_) => None,
        }
    }
}

/// `error` for the log, which must not hold what an agent's own program said.
fn without_agents_words(error: &Error) -> String {
    match error {
        Error::Run(run) => match run.problem {
            Problem::Failed { code, .. } => {
                let problem = Problem::Failed {
                    code,
                    stderr: String::new(),
                };
                let program = run.program.clone();
                RunError { program, problem }.to_string()
            }
            Problem::NoHome
            | Problem::NotRun(_)
            | Problem::NotUnderstood
            | Problem::TooOld { .. } => run.to_string(),
        },
        Error::File(error) | Error::Removal(error) | Error::Bridge(error) => error.to_string(),
        Error::EntryLeft(path) => format!("left, it names no program: {}", path.display()),
        Error::MayBeLeft(path) => format!("may be left in {}", path.display()),
        Error::NotRemoved => "the agent still has it after the removal".into(),
        Error::NotInstalled => "the agent's program was not found".into(),
        Error::CliUnknown => "the path of this program is not usable".into(),
        Error::Blocked(_) => "the agent keeps it off".into(),
        Error::NotConfirmed { .. } => "the agent did not confirm it".into(),
    }
}

/// The config files that `what` may be in, as [`Became::Failed`] tells them.
fn files_of(real: &Real, what: What) -> Vec<PathBuf> {
    match what {
        What::Bridge(_) => Vec::from_iter(status_bridge::settings_file(real.os, real.system)),
        What::StartAtLogin | What::Models | What::Updates | What::Downloads => Vec::new(),
        What::Entry(id) => real.configs(id),
    }
}

/// The downloads that [`clean_up`] would delete now; `None` also when they cannot be told, and in a
/// test build. Changes nothing. Blocking.
///
/// Decision record: `docs/adr/0142-uninstall-deletes-downloads-keeps-content.md`.
pub fn downloads() -> Option<Downloads> {
    let endpoint = crate::ipc::endpoint().ok()?;
    let data = uninstall::Here { endpoint }.own_data();
    data.inspect_err(|error| log::warn!("removal watcher: no look at the downloads: {error:#}"))
        .ok()?
        .to_delete()
}

/// Takes the removed Toolcrab out of the agents of this computer, then removes its start at login and
/// the files it downloaded. Gives `told` a line for each thing as soon as its step ends. A failure
/// stops no later step; the error at the end names what is left. An error without any line means that
/// nothing was tried. Logs the cause of each failure, without the words of an agent's own program. The
/// settings, the history, the recordings, the watcher and its kept copy stay. Blocking, also for the
/// agents' own programs.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
/// Decision record: `docs/adr/0142-uninstall-deletes-downloads-keeps-content.md`.
pub fn clean_up(permit: &Permit, told: &mut dyn FnMut(Line)) -> Result<()> {
    let os = Os::CURRENT;
    let dirs = toolcrab_platform::app_dirs().context("nothing was tried")?;
    let endpoint = crate::ipc::endpoint().context("nothing was tried")?;
    let mut real = Real {
        os,
        system: &RealSystem,
        detections: &detect::detect(os, &RealSystem),
        cli: Path::new(cli_path()),
        saved: &dirs.data.join(status_bridge::SAVED_FILE),
        outside: &uninstall::Here { endpoint },
    };
    clean_up_with(permit, &mut real, told)
}

/// [`clean_up`] with the system of `real`, whose program is the kept copy.
fn clean_up_with(permit: &Permit, real: &mut Real, told: &mut dyn FnMut(Line)) -> Result<()> {
    let looks = *real;
    let left = uninstall::after_removal(permit, real, &mut |item, outcome| {
        let Some(line) = Line::of(item, outcome, |what| files_of(&looks, what)) else {
            log::error!("removal watcher: no line for the outcome of {item}");
            return;
        };
        if let Some(why) = line.for_log() {
            log::error!("removal watcher: {item}: {why}");
        }
        told(line);
    });
    let names: Vec<String> = left.iter().map(Item::to_string).collect();
    ensure!(names.is_empty(), "not removed: {}", names.join(", "));
    Ok(())
}

#[cfg(test)]
mod tests;
