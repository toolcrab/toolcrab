# 0133. Known limit: Claude Code turned off for the home folder only still reads "Connected"

- Status: Accepted
- Date: 2026-12-29

## Context

Claude Code has no switch in the entry of an MCP server. It keeps a list for each folder,
`projects.<folder>.disabledMcpServers`, and does not start a server on that list in that folder. In
other folders the server still works.

Toolcrab registers its server for all folders (`--scope user`) and reads it with
`claude mcp get toolcrab`, run in the home folder. It compares the `Command:` line and the first word
of the `Args:` line, and nothing else. When the server is turned off for the home folder, the
answer has the line "Status: ⊘ Disabled for this project (re-enable via /mcp)". This was seen on
Claude Code 2.1.354. Toolcrab does not read that line, so the row says "Connected".

## Decision

Toolcrab shows whether the entry is registered, not whether it is on in a folder. The owner
accepted this limit on 2026-12-29.

It is not fixed now because the entry itself is on and works in every other folder.

## Options considered

- **Read the `Status:` line and show the entry as turned off.** It lost because the line speaks of the
  home folder only. The row would then offer Connect, which removes and adds the entry
  (`Plan::Replace`). It was not shown that this clears the list of the folder.

## Consequences

- With the server turned off for the home folder, the row says "Connected", but Claude Code does not
  start the server there. The user turns it on again with `/mcp` in Claude Code.
- A server turned off for any other folder is not seen either, because Toolcrab asks only from the
  home folder.

## Code

- `crates/toolcrab/src/agents/connect.rs`: `parse_status`, `args`, `run`.
