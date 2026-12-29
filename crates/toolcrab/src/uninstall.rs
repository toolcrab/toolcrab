//! `toolcrab uninstall`: takes this copy of Toolcrab out of other programs before it is removed, and
//! unless `--integrations-only` is given quits it and removes its entries in the system. It runs
//! without the app, and is a word of the command line only: no agent can call it.

mod facts;
mod plan;
mod quit;
mod report;
mod run;

use std::io::{BufRead, Write};

use crate::cli::{EXIT_COMMAND_ERROR, EXIT_OK, EXIT_USAGE};

use plan::Plan;
pub use plan::Scope;
pub use quit::Here;
pub use run::Real;

const WORD: &str = "uninstall";
const INTEGRATIONS_ONLY: &str = "--integrations-only";
const YES: &str = "--yes";
const DRY_RUN: &str = "--dry-run";

/// The flags of a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Flags {
    pub scope: Scope,
    /// Do not ask.
    pub yes: bool,
    /// Only tell the plan. It wins over `yes`.
    pub dry_run: bool,
}

/// `Some(Ok)` for `toolcrab uninstall [--integrations-only] [--dry-run] [--yes]`, in any order;
/// `Some(Err)` for other words after `uninstall`.
pub fn call(args: &[String]) -> Option<Result<Flags, String>> {
    let (first, rest) = args.split_first()?;
    if first != WORD {
        return None;
    }
    let given = |flag: &str| rest.iter().any(|arg| arg == flag);
    let other = rest
        .iter()
        .find(|arg| ![INTEGRATIONS_ONLY, DRY_RUN, YES].contains(&arg.as_str()));
    Some(if let Some(other) = other {
        Err(format!(
            "`toolcrab {WORD}` takes only `{INTEGRATIONS_ONLY}`, `{DRY_RUN}` and `{YES}`, not \
             `{other}`"
        ))
    } else {
        Ok(Flags {
            scope: if given(INTEGRATIONS_ONLY) {
                Scope::Integrations
            } else {
                Scope::Everything
            },
            yes: given(YES),
            dry_run: given(DRY_RUN),
        })
    })
}

/// Why an uninstall ends before anything is looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stopped {
    pub exit: i32,
    pub why: &'static str,
}

/// Asks on `prompt` and reads one line of `answer`, unless `yes` is given. Only `y` and `yes` agree;
/// any other answer is [`EXIT_COMMAND_ERROR`], and no `terminal` to ask in is [`EXIT_USAGE`].
pub fn consent(
    scope: Scope,
    yes: bool,
    terminal: bool,
    answer: &mut dyn BufRead,
    prompt: &mut dyn Write,
) -> Result<(), Stopped> {
    if yes {
        return Ok(());
    }
    if !terminal {
        return Err(Stopped {
            exit: EXIT_USAGE,
            why: "without a terminal to ask in, `toolcrab uninstall` needs `--yes`",
        });
    }
    let question = match scope {
        Scope::Integrations => "Take Toolcrab out of every agent on this computer?",
        Scope::Everything => {
            "Take Toolcrab out of every agent on this computer, quit it and remove its entries from \
             the system?"
        }
    };
    let _ = write!(prompt, "{question} [y/N] ");
    let _ = prompt.flush();
    let mut line = String::new();
    match answer.read_line(&mut line) {
        Ok(_) if ["y", "yes"].contains(&line.trim().to_ascii_lowercase().as_str()) => Ok(()),
        _ => Err(Stopped {
            exit: EXIT_COMMAND_ERROR,
            why: "cancelled, nothing was changed",
        }),
    }
}

/// Takes this copy of Toolcrab out of the agents of `real`, Claude Code's status line and hooks also
/// when the user's own line cannot be read, then removes the backups beside the files that are clean
/// now, and for [`Scope::Everything`] quits the app, ends the other processes of this program and
/// removes its login entry and on Linux its apps-menu entry; an app that stays keeps these entries.
/// Writes one line per item to `out`, and to `err` once more each line that asks the user to do
/// something. [`EXIT_COMMAND_ERROR`] when a step failed or something of this copy's is left against
/// its will, else [`EXIT_OK`], also after a status line that could not be put back. Blocking.
///
/// Decision record: `docs/adr/0135-uninstall-takes-the-whole-bridge.md`.
/// Decision record: `docs/adr/0136-uninstall-leaves-no-entry-or-backup-unsaid.md`.
/// Decision record: `docs/adr/0138-uninstall-quits-the-app-first.md`.
pub fn remove(scope: Scope, real: &mut Real, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let plan = planned(scope, real);
    report::write(&run::run(&plan, real), out, err)
}

/// Writes to `out` what [`remove`] would do with the same arguments, and changes nothing. Blocking.
pub fn dry_run(scope: Scope, real: &Real, out: &mut dyn Write) -> i32 {
    report::write_plan(&planned(scope, real), out);
    EXIT_OK
}

fn planned(scope: Scope, real: &Real) -> Plan {
    let mut facts = facts::look(real.os, real.system, real.detections, real.cli, real.saved);
    if scope == Scope::Everything {
        facts.running = quit::look(real.os, real.system, real.outside, real.cli);
        facts.entries = facts::os_entries(real.os, real.outside);
    }
    plan::plan(&facts, scope)
}

#[cfg(test)]
mod entry_tests;
#[cfg(test)]
mod plan_tests;
#[cfg(test)]
mod quit_tests;
#[cfg(test)]
mod tests;
