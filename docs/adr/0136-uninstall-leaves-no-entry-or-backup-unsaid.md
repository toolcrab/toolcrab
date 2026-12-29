# 0136. An uninstall looks into the config file when an agent's CLI is missing, and removes its backups

- Status: Accepted
- Date: 2026-12-29

## Context

Claude Code, Codex and Hermes take Toolcrab's MCP entry through their own CLI. When that CLI was not
found, the removal said "not installed" and ended with exit code 0. But the config file stays when an
agent is removed, or when its program is in a folder Toolcrab does not know. The entry was then left,
and nothing said so.

Two files can hold the entry of one agent. OpenCode has `opencode.json` and `opencode.jsonc`. Claude
Desktop on Windows has its classic folder and the folder of a Store package. Only one of them was
looked at.

Before each edit Toolcrab keeps `<file>.toolcrab-backup` beside the file. Nothing removed these
backups. A backup is a full copy of another program's settings and can hold its tokens.

## Decision

**A missing CLI**

- The agent's config file is read. "Not installed" now means that no entry is in it.
- Claude Code's `.claude.json` is JSON. The entry is taken out with the same byte-keeping edit, guards and
  owner rule as Claude Desktop's, from the user scope and from the local scope of the home folder. A file
  that cannot be edited safely is an error that names it.
- Codex' `config.toml` is only read, with the `toml` crate that the app already uses for its own settings.
  That crate cannot write a file back with its comments and layout. An entry of this copy is an error
  that names the file and the tables to delete.
- Hermes' `config.yaml` is not parsed, because no YAML parser is in the app. A line outside a comment that
  contains `toolcrab` is an error that says the entry may be there. It cannot tell another copy's entry.
- This holds for every removal, also for Disconnect and `toolcrab disconnect-agents`: an entry left
  without a word is the same defect there.

**Two files of one agent**: every removal looks at both. A Connect still uses the one the agent prefers.

**Claude Code's scopes**: one name can be in the local scope of the home folder and in the user scope.
`claude mcp get` shows only the entry that wins, so its answer cannot tell what the other scope holds.

- A removal by the CLI reads both scopes from `.claude.json`, asks the owner rule for each entry, and runs
  `claude mcp remove` with the scope of each entry it takes. Another copy's entry stays.
- For an entry with a variable in its program, and when the file holds none, the program that
  `claude mcp get` shows counts.
- When the file cannot be read, nothing is removed: a guess could take another copy's entry.
- When the entry shown is ours but in neither scope (a project's `.mcp.json`), the removal is an error.
- A Connect replaces the entry shown in its own scope. It does not touch the other scope.

**OpenCode's two places**: one file can hold the name under `mcp.servers` and directly under `mcp`, and the
version decides which one OpenCode takes. An Update clears the place that OpenCode takes, whoever wrote it,
because the new entry must win there. In the other place the owner rule decides, so another copy's entry
stays and an old one of ours goes.

**Disconnect in Settings** takes the entry shown even when another copy wrote it, because the user asked
for it. But when one of the agent's places holds an entry that the uninstall would take, only such entries
go. This is the same for Claude Code's scopes, OpenCode's files and Claude Desktop's folders.

**Backups**

- `toolcrab uninstall` removes the backup of each file in which nothing of Toolcrab's is left, after all
  removals. A half-written `<file>.toolcrab-backup.tmp` always goes.
- A backup stays, and the report names it, when its file still holds an entry of any copy or cannot be
  read, and when the user's own status line cannot be read
  ([0135](0135-uninstall-takes-the-whole-bridge.md)). That last test looks at the kept file and not at what
  this run did, so a second run does not delete what the first one kept.
- Disconnect keeps its backup. It guards the edit just made, and the program is still there to use it.

**The report**: every item has one line on stdout. Each line that asks the user for something is written
to stderr too, because the Windows uninstaller shows only stderr. The exit code is 1 when a step failed
or something is left against the will of this copy. A backup kept for the lost status line is not a
failure, as in 0135.

## Options considered

- **Take the table out of `config.toml` by searching the text.** Not done: TOML writes the same table in
  several ways, and a wrong cut breaks Codex' settings. Whether to add an editing crate is open.
- **Treat a missing CLI as a failure always.** It lost because a user need not have all five agents.
- **Remove the backups at Disconnect too.** It lost because the user would have no way back from a wrong
  edit.
- **Remove `<file>.<pid>-<n>.tmp` as well.** Not done: the name does not show that Toolcrab wrote it.

## Consequences

- Without the CLI, an entry in Codex' or Hermes' config needs the user, and the exit code is 1 until it is
  gone. For Hermes any other mention of `toolcrab` in the file does the same.
- `disconnect-agents` can now end with exit code 1 where it said "not installed".

## Code

- `crates/toolcrab/src/agents.rs`: `Agent::config_files`.
- `crates/toolcrab/src/agents/connect.rs`: `disconnect_owned`, `take_from_files`, `look`,
  `claude_file_entries`, `disconnect_claude`, `holds_taken`.
- `crates/toolcrab/src/agents/config_file.rs`: `codex_held`, `hermes_held`, `removal_places`,
  `plan_replace`.
- `crates/toolcrab/src/agents/backups.rs`: `clear`.
- `crates/toolcrab/src/uninstall.rs`: `remove`.
