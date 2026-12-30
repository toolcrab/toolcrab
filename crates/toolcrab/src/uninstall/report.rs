//! The words for a plan and for what became of it, one line per item.

use std::io::Write;

use toolcrab_platform::KeptFor;

use super::plan::{Expect, Item, Keep, Note, OsEntry, Plan};
use super::run::Outcome;
use crate::cli::{EXIT_COMMAND_ERROR, EXIT_OK};
use crate::settings_window::agent_rows::file_reason;

/// What a report line asks of the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    Nothing,
    /// It worked, but there is something for the user to read or do.
    Look,
    /// Something is left that the user has to remove.
    Failure,
}

/// The report line of `item`, and what it asks of the user.
pub fn line(item: &Item, outcome: &Outcome) -> (Need, String) {
    let (need, text) = match outcome {
        Outcome::Removed(_) if *item == Item::App => (Need::Nothing, "quit".into()),
        Outcome::Removed(_) if *item == Item::Helpers => (Need::Nothing, "ended".into()),
        Outcome::Removed(_) if *item == Item::Volumes => (Need::Nothing, "given back".into()),
        Outcome::Removed(_) if *item == Item::Permissions => {
            (Need::Nothing, permissions_reset(Tense::Done).into())
        }
        Outcome::Removed(notes) => removed(item, notes, Tense::Done),
        Outcome::NothingThere => (Need::Nothing, nothing_there(item).into()),
        Outcome::Kept(keep) => kept(item, keep),
        Outcome::Failed { why, by_hand, .. } => {
            let text = match (item, why) {
                (Item::App, why) => {
                    let why = why.as_deref().unwrap_or_default();
                    format!("still running. {why} {by_hand}")
                }
                (Item::Volumes, why) => {
                    let why = why.as_deref().unwrap_or_default();
                    format!("not given back. {why} {by_hand}")
                }
                (Item::Permissions, why) => {
                    let why = why.as_deref().unwrap_or_default();
                    format!("not reset. {why} {by_hand}")
                }
                (_, None) => format!("not removed. {by_hand}"),
                (
                    Item::Temp(_)
                    | Item::Backup(_)
                    | Item::Leftover(_)
                    | Item::Downloads(_)
                    | Item::OwnFiles(_)
                    | Item::Program(_),
                    Some(why),
                ) => format!("not removed: {why} {by_hand}"),
                (
                    Item::Bridge(_) | Item::Entry(_) | Item::Helpers | Item::OsEntry(_),
                    Some(why),
                ) => format!("failed: {why} {by_hand}"),
            };
            (Need::Failure, text)
        }
    };
    (need, format!("{item}: {text}"))
}

fn nothing_there(item: &Item) -> &'static str {
    match item {
        Item::App => "not running",
        Item::Helpers => "none running",
        Item::Volumes => "nothing to give back",
        Item::Permissions => "nothing to reset",
        Item::Bridge(_)
        | Item::Entry(_)
        | Item::Temp(_)
        | Item::Backup(_)
        | Item::OsEntry(_)
        | Item::Leftover(_)
        | Item::Downloads(_)
        | Item::OwnFiles(_)
        | Item::Program(_) => "nothing there",
    }
}

/// Whether a removal is told after or before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tense {
    Done,
    WouldBe,
}

fn permissions_reset(tense: Tense) -> &'static str {
    match tense {
        Tense::Done => "reset, so a new install asks for them again",
        Tense::WouldBe => "would be reset, so a new install would ask for them again",
    }
}

fn removed(item: &Item, notes: &[Note], tense: Tense) -> (Need, String) {
    let mut need = Need::Nothing;
    let (be, back, none, trashed) = match tense {
        Tense::Done => ("", "is back", "has none now", "it is"),
        Tense::WouldBe => (
            "would be ",
            "would be back",
            "would have none",
            "it would be",
        ),
    };
    let mut text = match item {
        Item::Downloads(_) => format!("{be}deleted"),
        _ => format!("{be}removed"),
    };
    for note in notes {
        match note {
            Note::LineBack => text.push_str(&format!(", your earlier status line {back}")),
            Note::LineLost {
                why,
                kept,
                settings,
            } => {
                need = Need::Look;
                text.push_str(&format!(
                    ". Your earlier status line could not be read, so Claude Code {none}. {} \
                     What was kept is still in {}. To set your line again, open {settings}",
                    file_reason(why),
                    kept.display(),
                ));
            }
            Note::InTrash => text.push_str(&format!(", {trashed} in the Trash")),
            Note::OtherCopyStays if matches!(item, Item::Entry(_)) => {
                text.push_str("; the MCP server of another copy of Toolcrab is kept");
            }
            Note::OtherCopyStays => {
                text.push_str("; what another copy of Toolcrab added is kept");
            }
        }
    }
    if tense == Tense::WouldBe && matches!(item, Item::Program(_)) {
        text.push_str(". If a step before it fails, it would be kept");
    }
    (need, text)
}

/// Why `item` stays.
fn kept(item: &Item, keep: &Keep) -> (Need, String) {
    match keep {
        Keep::OtherCopy => {
            let text = match item {
                Item::Bridge(_) | Item::Helpers | Item::Volumes | Item::Permissions => {
                    "kept, they run another copy of Toolcrab"
                }
                Item::Entry(_)
                | Item::App
                | Item::OsEntry(_)
                | Item::Leftover(_)
                | Item::Downloads(_)
                | Item::OwnFiles(_)
                | Item::Program(_) => "kept, it runs another copy of Toolcrab",
                Item::Temp(_) | Item::Backup(_) => {
                    "kept, the file it was made of still has another copy of Toolcrab in it"
                }
            };
            (Need::Nothing, text.into())
        }
        Keep::StillHeld => (
            Need::Failure,
            "kept, because Toolcrab is still in the file it was made of. Delete this backup when \
             you have removed that by hand: it is a copy of the program's settings."
                .into(),
        ),
        Keep::Unchecked(error) => (
            Need::Failure,
            format!(
                "kept, because the file it was made of could not be checked. {} Delete this backup \
                 by hand when you no longer need it: it is a copy of the program's settings.",
                file_reason(error)
            ),
        ),
        Keep::LineLost => (
            Need::Look,
            "kept, because your earlier status line could not be read. It holds Claude Code's \
             settings as they were before Toolcrab's last change. Delete it when you no longer \
             need it."
                .into(),
        ),
        Keep::Entry(KeptFor::OtherProgram(path)) => (
            Need::Nothing,
            match item {
                Item::OsEntry(OsEntry::Watcher) => {
                    format!("kept, it watches another program: {}", path.display())
                }
                _ => format!("kept, it starts another program: {}", path.display()),
            },
        ),
        Keep::Entry(KeptFor::NotUnderstood) if *item == Item::OsEntry(OsEntry::Watcher) => (
            Need::Failure,
            "kept, because it cannot be told which program it watches. Delete it by hand if you \
             have no other copy of Toolcrab."
                .into(),
        ),
        Keep::Entry(KeptFor::NotUnderstood) => (
            Need::Failure,
            "kept, because it cannot be told which program it starts. Delete it by hand if it is \
             Toolcrab's."
                .into(),
        ),
        Keep::Shared(app) => (
            Need::Nothing,
            format!(
                "kept, another copy of Toolcrab has the same ones: {}",
                app.display()
            ),
        ),
        Keep::NotReached(apps) => (
            Need::Look,
            format!(
                "given back, except for these apps, which could not be reached: {}. If one of them \
                 sounds wrong the next time it plays, set its volume and output device yourself in \
                 the system's sound settings.",
                apps.join(", ")
            ),
        ),
        Keep::MaybeOnlyCopy => (
            Need::Failure,
            "kept, because it may be the only copy of an installed Toolcrab. Delete it by hand if you \
             do not need it. File managers hide it, because its name starts with a dot."
                .into(),
        ),
        Keep::Link => (
            Need::Look,
            "kept, because it is a link to another place. Delete what it leads to yourself.".into(),
        ),
        Keep::PersonsContent => (
            Need::Nothing,
            "kept, because your settings, history or recordings can be in it. Delete this folder \
             yourself if you do not need them."
                .into(),
        ),
        Keep::Package => (
            Need::Look,
            "kept, because it was installed as a package. To remove it, run \
             `sudo apt remove toolcrab`."
                .into(),
        ),
        Keep::Unmanaged => (
            Need::Look,
            "kept, because it is a development build or was put there by hand. Delete it yourself \
             if you do not need it."
                .into(),
        ),
        Keep::StepFailed => (
            Need::Failure,
            "kept, because a step above failed. Fix that, then run `toolcrab uninstall` again."
                .into(),
        ),
        Keep::AppRuns => {
            let left = match item {
                Item::Volumes => "not given back",
                Item::Permissions => "not reset",
                _ => "not removed",
            };
            let text = format!("{left}: Toolcrab is still running");
            (Need::Failure, text)
        }
    }
}

/// The report of a run, written while it runs.
///
/// Decision record: `docs/adr/0137-uninstall-one-plan-one-executor.md`.
pub struct Report<'a> {
    out: &'a mut dyn Write,
    /// The lines so far that ask the user to do something.
    asking: Vec<(Need, String)>,
}

impl<'a> Report<'a> {
    pub fn new(out: &'a mut dyn Write) -> Self {
        let asking = Vec::new();
        Report { out, asking }
    }

    /// Writes the line of `item` and flushes it.
    pub fn tell(&mut self, item: &Item, outcome: &Outcome) {
        let (need, text) = line(item, outcome);
        let _ = writeln!(self.out, "{text}");
        let _ = self.out.flush();
        if need != Need::Nothing {
            self.asking.push((need, text));
        }
    }

    /// Writes to `err` once more each line that asks the user to do something.
    /// [`EXIT_COMMAND_ERROR`] when a line was a [`Need::Failure`], else [`EXIT_OK`].
    pub fn end(self, err: &mut dyn Write) -> i32 {
        for (_, text) in &self.asking {
            let _ = writeln!(err, "{text}");
        }
        if self.asking.iter().any(|(need, _)| *need == Need::Failure) {
            EXIT_COMMAND_ERROR
        } else {
            EXIT_OK
        }
    }
}

/// Writes what `plan` would do, one line per item, then what it would keep and why.
pub fn write_plan(plan: &Plan, out: &mut dyn Write) {
    let _ = writeln!(out, "Dry run, nothing is changed.");
    for (item, expect) in plan.steps.iter().flat_map(|step| &step.items) {
        let text = match (expect, item) {
            (
                Expect::Remove,
                Item::Bridge(_)
                | Item::Entry(_)
                | Item::Temp(_)
                | Item::OsEntry(_)
                | Item::Leftover(_)
                | Item::Downloads(_)
                | Item::OwnFiles(_)
                | Item::Program(_),
            ) => &removed(item, &plan.notes_of(item), Tense::WouldBe).1,
            (Expect::Remove, Item::Backup(_)) => {
                "would be removed once nothing of Toolcrab is left in the file it was made of"
            }
            (Expect::Remove | Expect::Unsure, Item::Volumes) => {
                "would be given back, and the apps named where that cannot be done"
            }
            (Expect::Remove, Item::Permissions) => permissions_reset(Tense::WouldBe),
            (Expect::Remove, Item::App) => "would be asked to quit",
            (Expect::Remove, Item::Helpers) => "would be ended",
            (Expect::NothingThere, item) => nothing_there(item),
            (Expect::Unsure, _) => {
                "would be checked: what can be removed shows only when it is done"
            }
            (Expect::ByHand, _) => {
                "would not be removed: the agent's own program was not found, and its config file does \
                 not tell whether the entry is this copy's. The uninstall will say what to delete by hand"
            }
        };
        let _ = writeln!(out, "{item}: {text}");
    }
    for (item, keep) in &plan.kept {
        let _ = writeln!(out, "{item}: {}", kept(item, keep).1);
    }
}
