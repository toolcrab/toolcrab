# 0137. One pure plan and one executor for every uninstall surface

- Status: Accepted
- Date: 2026-12-29

## Context

`toolcrab uninstall --integrations-only` takes Toolcrab out of the agents and removes the backups. The
uninstall will grow: the running app, the login entry, the user's data and the program itself. It will
also be shown in more places than the command line: a dialog that tells beforehand what will happen, and a
window after it. If each place had its own list of items, they would soon tell different things.

A preview also needs to know what a removal would do. The removal rules are long (a kept status line,
hooks in shared groups, entries of another copy), and a second copy of them would drift.

## Decision

- **Facts, then a plan, then a run.** `look` reads and changes nothing. `plan` is a pure function of the
  facts: ordered steps with their items, and the items that stay, each with its reason. `run` does the
  steps through the `Actions` trait.
- **Data, not sentences.** Plan and outcomes name items and reasons. The words are made in one place,
  `report.rs`, for the preview and for the report.
- **The plan predicts, the removal decides.** The facts use the same readers of the config files as the
  removal, not a copy of its rules. What they cannot tell is `Unsure`, and the preview says so. Every agent
  has a step also when nothing was found, because the removal looks again.
- **For the files Toolcrab edits, the facts make the same change as the removal and do not write it.** So
  they also know what is left in the file, and that decides about its backup. The user's own status line is
  read too: when it cannot be read, the backup of Claude Code's settings stays.
- **What a removal tells besides is in the plan too.** Another copy's part that stays beside the removed one,
  and the user's status line that comes back or is lost, are the same `Note` in the plan and in the outcome,
  and `report.rs` has one text for both. Whether Toolcrab's status line goes shows in the planned change: it
  is another one with a line to put back than without.
- **Where an agent's CLI answers, its config file counts only when nothing else has a say.** The preview says
  "would be checked" in these cases:
  - Claude Code: an administrator's `managed-mcp.json`, a `.mcp.json` that names Toolcrab in the home folder
    or above it, an entry in the local scope of one of those folders, an entry with no program or with a
    variable (`${`) in it. The removal asks from the home folder, so other projects do not matter.
  - Codex: an entry in `/etc/codex/config.toml` or `/etc/codex/managed_config.toml`, or one with no program.
  - Hermes: every config that names Toolcrab outside a comment, because its format is not parsed.
  - A config file or one of these other files that cannot be read.
- **Where that CLI is missing, the removal reads the file, and the preview tells the same.** For
  Hermes, and for a Codex entry that names no program, that is an item that only the user can remove
  (`Expect::ByHand`).
- **A step gives the outcomes of the items it met.** Removing an entry makes a backup, so the backups that
  the last step meets are not all known when the plan is made.
- **A failure is an outcome.** It stops no step after it, with the two exceptions of
  [0138](0138-uninstall-quits-the-app-first.md): an app that still runs, and the program itself, which stays after
  a failure. The exit code comes from the outcomes.
- **Lines are printed as each step ends.** `run` gives the outcomes of a step to its caller before the next
  step starts, and `Report` writes and flushes each line at once. The reset of the macOS permissions and the
  removal of the program can end or hang the process. What was done before them is then already told. The
  items left after a failed quit come the same way. The lines that ask the user to do something are repeated
  on stderr after the last step, as one list. When the process ends before that, they are only on stdout.
- `--dry-run` prints the plan. It runs no agent's CLI, so it is quick and cannot change an agent.
- **On macOS and Linux every form of `toolcrab uninstall`, the preview too, refuses to run as root.** No step
  needs root, and under `sudo` the home folder, the processes and the launchd domain can be root's: the run would
  miss everything of the person and still report success. The refusal comes before the question, with exit code 2.

## Options considered

- **Run the real removal against a copy of the files in memory.** It would predict every case. It lost
  because agents with a CLI are changed by that CLI, which cannot be run without its effect.
- **One step per item.** It lost because one call removes both parts of Claude Code, and the backups are
  known only after the agents.
- **Leave out the steps for which nothing was found.** It lost because a wrong prediction would then leave
  something behind without a word.

## Consequences

- The report can name an item that the preview did not, such as a backup made by the removal.
- "Would be removed" can still end in a failure that no file shows: an agent's CLI that fails or times out,
  or a file that another program changes at that moment.
- A new step needs a variant of `Work` and `Item`, a method of `Actions`, a rule in `plan` and its words in
  `report.rs`.

## Code

- `crates/toolcrab/src/uninstall/plan.rs`: `plan`, `Plan`, `Work`, `Item`, `Note`.
- `crates/toolcrab/src/uninstall/facts.rs`: `look`, `in_file`, `entry`.
- `crates/toolcrab/src/agents/connect.rs`: `cli_may_differ`.
- `crates/toolcrab/src/uninstall/run.rs`: `run`, `Actions`, `Real`.
- `crates/toolcrab/src/uninstall/report.rs`: `line`, `Report`, `write_plan`.
- `crates/toolcrab/src/uninstall.rs`: `may_start`, `remove`, `reported`, `dry_run`.
