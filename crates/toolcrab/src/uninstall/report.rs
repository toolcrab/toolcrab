//! The words for a plan and for what became of it, one line per item.

use std::io::Write;

use toolcrab_platform::KeptFor;

use super::plan::{Expect, Item, Keep, Plan};
use super::run::{Note, Outcome};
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
        Outcome::Removed(notes) => removed(notes),
        Outcome::NothingThere => (Need::Nothing, nothing_there(item).into()),
        Outcome::Kept(keep) => kept(item, keep),
        Outcome::Failed { why, by_hand } => {
            let text = match (item, why) {
                (Item::App, why) => {
                    let why = why.as_deref().unwrap_or_default();
                    format!("still running. {why} {by_hand}")
                }
                (_, None) => format!("not removed. {by_hand}"),
                (Item::Backup(_), Some(why)) => format!("not removed: {why} {by_hand}"),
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
        Item::Bridge(_) | Item::Entry(_) | Item::Backup(_) | Item::OsEntry(_) => "nothing there",
    }
}

fn removed(notes: &[Note]) -> (Need, String) {
    let mut need = Need::Nothing;
    let mut text = "removed".to_string();
    for note in notes {
        match note {
            Note::LineBack => text.push_str(", your earlier status line is back"),
            Note::LineLost {
                why,
                kept,
                settings,
            } => {
                need = Need::Look;
                text.push_str(&format!(
                    ". Your earlier status line could not be read, so Claude Code has none now. {} \
                     What was kept is still in {}. To set your line again, open {settings}",
                    file_reason(why),
                    kept.display(),
                ));
            }
            Note::OtherCopyStays => {
                text.push_str("; what another copy of Toolcrab added is kept");
            }
        }
    }
    (need, text)
}

/// Why `item` stays.
fn kept(item: &Item, keep: &Keep) -> (Need, String) {
    match keep {
        Keep::OtherCopy => {
            let text = match item {
                Item::Bridge(_) | Item::Helpers => "kept, they run another copy of Toolcrab",
                Item::Entry(_) | Item::App | Item::OsEntry(_) => {
                    "kept, it runs another copy of Toolcrab"
                }
                Item::Backup(_) => {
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
            format!("kept, it starts another program: {}", path.display()),
        ),
        Keep::Entry(KeptFor::NotUnderstood) => (
            Need::Failure,
            "kept, because it cannot be told which program it starts. Delete it by hand if it is \
             Toolcrab's."
                .into(),
        ),
        Keep::AppRuns => (
            Need::Failure,
            "not removed: Toolcrab is still running".into(),
        ),
    }
}

/// Writes one line per item to `out`, and to `err` once more each line that asks the user to do
/// something. [`EXIT_COMMAND_ERROR`] when a line is a [`Need::Failure`], else [`EXIT_OK`].
pub fn write(results: &[(Item, Outcome)], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let lines: Vec<(Need, String)> = results
        .iter()
        .map(|(item, outcome)| line(item, outcome))
        .collect();
    for (_, text) in &lines {
        let _ = writeln!(out, "{text}");
    }
    for (_, text) in lines.iter().filter(|(need, _)| *need != Need::Nothing) {
        let _ = writeln!(err, "{text}");
    }
    if lines.iter().any(|(need, _)| *need == Need::Failure) {
        EXIT_COMMAND_ERROR
    } else {
        EXIT_OK
    }
}

/// Writes what `plan` would do, one line per item, then what it would keep and why.
pub fn write_plan(plan: &Plan, out: &mut dyn Write) {
    let _ = writeln!(out, "Dry run, nothing is changed.");
    for (item, expect) in plan.steps.iter().flat_map(|step| &step.items) {
        let text = match (expect, item) {
            (Expect::Remove, Item::Backup(_)) => {
                "would be removed once nothing of Toolcrab is left in the file it was made of"
            }
            (Expect::Remove, Item::Bridge(_) | Item::Entry(_) | Item::OsEntry(_)) => {
                "would be removed"
            }
            (Expect::Remove, Item::App) => "would be asked to quit",
            (Expect::Remove, Item::Helpers) => "would be ended",
            (Expect::NothingThere, item) => nothing_there(item),
            (Expect::Unsure, _) => {
                "would be checked: what can be removed shows only when it is done"
            }
            (Expect::ByHand, _) => {
                "would not be removed: that needs the agent's own program, which was not found. The \
                 uninstall will say what to delete by hand"
            }
        };
        let _ = writeln!(out, "{item}: {text}");
    }
    for (item, keep) in &plan.kept {
        let _ = writeln!(out, "{item}: {}", kept(item, keep).1);
    }
}
