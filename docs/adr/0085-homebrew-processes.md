# 0085. Running and stopping Homebrew

- Status: Accepted
- Date: 2026-12-28

## Context

Toolcrab runs `brew` as a child process, with its input closed ([ARCHITECTURE.md, section
7](../../ARCHITECTURE.md#7-platform-layer)). A stop ends a read at once and gives an operation time
to end ([section 9](../../ARCHITECTURE.md#9-polling-threads-and-state)). This record adds the
reasons and the details of the kill.

## Decision

Processes:

- `brew` gets no terminal and no input. A `sudo` password prompt then fails at once and does not
  wait.
- A read changes nothing, so it is safe to kill its whole process group.
- In `kill_group` the child is reaped before the group is checked. As a zombie it still counts as a
  member of the group.
- A cancelled operation asks only the child we spawned to end, by its own pid, not the group.

Refresh and upgrade:

- A refresh looks for `brew` again when it was missing, as it may have been installed since.
- Every surface calls the section's `focus` when it shows the section, so `focus` also reads
  Homebrew again.
- "Upgrade all" is active when any package can be upgraded, dependencies included. `brew` upgrades
  outdated dependencies too, even when no top-level package is outdated.

## Consequences

- A package whose installer needs a password cannot be upgraded from Toolcrab.
- `kill_group` must never be used for an operation that changes the installation.
- A surface that shows the section without calling `focus` shows an old state.

## Code

- `crates/toolcrab_homebrew/src/service/brew.rs`: `command`, `kill_group`, `SystemRunner::read`,
  `SystemRunner::stream`.
- `crates/toolcrab_homebrew/src/lib.rs`: `refresh_value`.
- `crates/toolcrab_homebrew/src/ui/mod.rs`: `section`, `HomebrewSection::render_header`.
