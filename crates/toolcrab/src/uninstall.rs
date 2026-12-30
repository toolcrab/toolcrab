//! `toolcrab uninstall`: takes this copy of Toolcrab out of other programs before it is removed, and
//! unless `--integrations-only` is given quits it, removes its entries in the system and last the app
//! bundle or the AppImage itself. It runs without the app, and is a word of the command line only: no agent can call it.

mod copies;
mod data;
mod facts;
mod leftovers;
mod plan;
mod program;
mod quit;
mod report;
mod run;

use std::io::{BufRead, Write};

#[cfg(any(target_os = "macos", target_os = "linux"))]
use toolcrab_platform::removal_watch::Permit;

use crate::agents::Os;
use crate::cli::{EXIT_COMMAND_ERROR, EXIT_OK, EXIT_USAGE};

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use data::Downloads;
use plan::Plan;
pub use plan::Scope;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use plan::{Item, Keep, Note, OsEntry};
pub use quit::Here;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use quit::Outside;
use report::Report;
use run::Actions;
pub use run::Real;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use run::{Cause, Outcome};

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

/// Whether a call with `flags` by the user `uid` of `os` may start. A run as root on macOS or Linux is
/// [`EXIT_USAGE`] and asks nothing; else a call that is no dry run needs the [`consent`].
///
/// Decision record: `docs/adr/0137-uninstall-one-plan-one-executor.md`.
pub fn may_start(
    flags: Flags,
    os: Os,
    uid: u32,
    terminal: bool,
    answer: &mut dyn BufRead,
    prompt: &mut dyn Write,
) -> Result<(), Stopped> {
    if uid == 0 && matches!(os, Os::Mac | Os::Linux) {
        return Err(Stopped {
            exit: EXIT_USAGE,
            why: "run `toolcrab uninstall` without `sudo`, as the person who uses Toolcrab; \
                  nothing was changed",
        });
    }
    if flags.dry_run {
        return Ok(());
    }
    consent(flags.scope, flags.yes, terminal, answer, prompt)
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
    let _ = write!(prompt, "{} [y/N] ", question(scope, Os::CURRENT));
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

fn question(scope: Scope, os: Os) -> &'static str {
    match (scope, os) {
        (Scope::Integrations, _) => "Take Toolcrab out of every agent on this computer?",
        (Scope::Everything, Os::Mac) => {
            "Take Toolcrab out of every agent on this computer, quit it, remove its entries from the \
             system, reset its macOS permissions, delete its downloaded models and updates and move \
             the app to the Trash? Your settings, history and recordings stay."
        }
        (Scope::Everything, Os::Linux) => {
            "Take Toolcrab out of every agent on this computer, quit it, remove its entries from the \
             system, delete its downloaded models and updates and, if it is an AppImage, delete the \
             AppImage? Your settings, history and recordings stay."
        }
        (Scope::Everything, Os::Windows) => {
            "Take Toolcrab out of every agent on this computer, quit it, remove its entries from \
             the system and delete its downloaded models and updates? Your settings, history and \
             recordings stay."
        }
    }
}

/// Takes this copy of Toolcrab out of the agents of `real`, Claude Code's status line and hooks also
/// when the user's own line cannot be read, then removes the backups beside the files that are clean
/// now, and for [`Scope::Everything`] quits the app, ends the other processes of this program, gives
/// other apps the volumes back that it left changed, removes its removal watcher on macOS and Linux,
/// its login entry and on Linux its apps-menu entry, and on macOS resets its permissions unless another copy of the app has them too,
/// then removes what updates left beside the app, but no app that may be the only copy, deletes the
/// downloaded models and updates, but nothing behind a link, and last the app bundle or the AppImage
/// itself, which stays when an earlier step failed; an app that stays keeps all of these. The folders
/// with the settings, the history and the recordings stay, and are named also when the app stays.
/// Writes one line per item to `out` as its step ends, and after the last step to `err` once more each
/// line that asks the user to do something. [`EXIT_COMMAND_ERROR`] when a step failed or something of this copy's is left against
/// its will, else [`EXIT_OK`], also after a status line that could not be put back. Blocking.
///
/// Decision record: `docs/adr/0135-uninstall-takes-the-whole-bridge.md`.
/// Decision record: `docs/adr/0136-uninstall-leaves-no-entry-or-backup-unsaid.md`.
/// Decision record: `docs/adr/0138-uninstall-quits-the-app-first.md`.
/// Decision record: `docs/adr/0142-uninstall-deletes-downloads-keeps-content.md`.
pub fn remove(scope: Scope, real: &mut Real, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    reported(&planned(scope, real), real, out, err)
}

/// Runs `plan` with the report of [`remove`].
fn reported(
    plan: &Plan,
    actions: &mut dyn Actions,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let mut report = Report::new(out);
    run::run(plan, actions, &mut |item, outcome| {
        report.tell(&item, &outcome);
    });
    report.end(err)
}

/// Writes to `out` what [`remove`] would do with the same arguments, and changes nothing. Blocking.
pub fn dry_run(scope: Scope, real: &Real, out: &mut dyn Write) -> i32 {
    report::write_plan(&planned(scope, real), out);
    EXIT_OK
}

/// Removes what a Toolcrab that is already gone left in the agents of `real`, its entry that starts
/// it at login and the files it downloaded, and nothing else. `real` is the copy that asks: what an
/// existing other program added stays. Gives `told` each outcome as its step ends, and returns the
/// items that are left against the user's will. Blocking.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
/// Decision record: `docs/adr/0142-uninstall-deletes-downloads-keeps-content.md`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn after_removal(
    _permit: &Permit,
    real: &mut Real,
    told: &mut dyn FnMut(&Item, Outcome),
) -> Vec<Item> {
    let mut facts = facts::look(real.os, real.system, real.detections, real.cli, real.saved);
    facts.entries = facts::os_entries(real.os, real.outside);
    facts.own_data = facts::own_data(real.outside);
    let mut left = Vec::new();
    run::run(
        &plan::plan_after_removal(&facts),
        real,
        &mut |item, outcome| {
            let (need, _) = report::line(&item, &outcome);
            told(&item, outcome);
            if need == report::Need::Failure {
                left.push(item);
            }
        },
    );
    left
}

/// Whether [`after_removal`] would find something of the copy of `real` if its program were gone now;
/// what cannot be told counts as something, the removal watcher, what another copy added, an empty
/// folder for downloads and own folders whose paths cannot be told do not.
/// Takes no notice of the detections of `real` and runs no agent. Changes nothing. Blocking, also for
/// what [`crate::agents::System::shell_env`] waits for.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn anything_to_clean(real: &Real) -> bool {
    let undetected = |agent: &crate::agents::Agent| crate::agents::detect::Detection {
        id: agent.id,
        installed: false,
        program: None,
        config: None,
        chatgpt_app: false,
    };
    let detections = crate::agents::AGENTS.each_ref().map(undetected);
    let mut facts = facts::look(real.os, real.system, &detections, real.cli, real.saved);
    facts.entries = facts::os_entries(real.os, real.outside);
    facts.own_data = facts::own_data(real.outside).filter(|data| data.to_delete().is_some());
    let steps = plan::plan_after_removal(&facts).steps;
    let mut items = steps.iter().flat_map(|step| &step.items);
    items.any(|(_, expect)| *expect != plan::Expect::NothingThere)
}

fn planned(scope: Scope, real: &Real) -> Plan {
    let mut facts = facts::look(real.os, real.system, real.detections, real.cli, real.saved);
    if scope == Scope::Everything {
        facts.running = quit::look(real.os, real.system, real.outside, real.cli);
        facts.volumes = quit::look_at_volumes(real.os, real.outside);
        facts.entries = facts::os_entries(real.os, real.outside);
        facts.permissions = copies::permissions(real.os, real.system, real.outside, real.cli);
        facts.leftovers = leftovers::leftovers(real.os, real.system, real.outside, real.cli);
        facts.own_data = facts::own_data(real.outside);
        facts.program = program::program(real.os, real.system, real.outside, real.cli);
    }
    plan::plan(&facts, scope)
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod after_removal_tests;
#[cfg(test)]
mod data_tests;
#[cfg(test)]
mod download_tests;
#[cfg(test)]
pub(crate) mod entry_tests;
#[cfg(test)]
mod kept_folder_tests;
#[cfg(test)]
mod leftover_tests;
#[cfg(test)]
mod permission_tests;
#[cfg(test)]
mod plan_tests;
#[cfg(test)]
mod program_tests;
#[cfg(test)]
mod quit_tests;
#[cfg(test)]
mod report_tests;
#[cfg(test)]
mod tests;
