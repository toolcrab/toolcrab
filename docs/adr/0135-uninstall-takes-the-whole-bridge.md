# 0135. An uninstall takes the whole usage bridge, and every removal takes each hook of Toolcrab's

- Status: Accepted
- Date: 2026-12-29

## Context

[0129](0129-status-line-put-back-or-left.md) refuses to remove the usage bridge from Claude Code's
settings while the user's own status line, kept in Toolcrab's file, cannot be read. The refusal keeps
the hooks too. It is right while the program stays, because a later removal can put the line back.

When the program itself is being removed, no later removal comes. The status line and four hooks would
stay in the settings of another program. On Windows they are bare commands, so each of them would then
fail. The owner asked for an uninstall that removes everything Toolcrab added to other programs.

A second leftover did not depend on the kept file. A hook group in which the user had put a hook of
their own beside Toolcrab's counted as the user's as a whole. No removal took Toolcrab's hook out of it,
and nothing said so. The status did not count that hook either, so an install added a second one. No
ADR gave a reason for this. The rule came with the first version of the bridge (commit 84f2578d), which
compared and rewrote whole groups.

## Decision

**A kept line that cannot be read**

- The caller says what a removal does then: `Unreadable::Refuse` or `Unreadable::Drop`.
- Disconnect and `toolcrab disconnect-agents` refuse, as 0129 says.
- `toolcrab uninstall` drops. The normal way comes first: a line that can be read is put back byte for
  byte. Only when the file is unreadable, not UTF-8 or broken, the `statusLine` member is removed whole,
  with Toolcrab's hooks. Every other byte of the settings stays.
- The unreadable file is left where it is. It may be the only trace of the user's line. The report names
  it, and the settings file to put the line back into.
- Dropping a line is a success with its own text, not a failure: there is no step left to repeat.

**A group shared with the user's hooks**

- Hooks are looked at one by one, not by group. Every removal takes Toolcrab's hook out of the group and
  leaves the user's hooks and all other bytes. A group that holds nothing else goes whole.
- Status and install count the same way. A shared group with the current command counts as installed. An
  install takes an old command out of a shared group before it adds its own group.
- The hook is also taken from an event that Toolcrab does not use, where the user copied it.
- When Toolcrab's command stands where no hook belongs (a repeated `hooks` key, no group around it), the
  removal is refused with an error and nothing is written. It is never left behind without a word.

## Options considered

- **Drop the line on Disconnect too.** It lost for the reason in 0129: a refusal loses nothing there.
- **Refuse at uninstall too and tell the user what to delete.** It lost because the user would have to
  edit another program's file by hand, and a silent uninstall has nobody to tell.
- **Delete the unreadable file with the line.** It lost because the line may still be read from it by
  hand, for example after its permissions are repaired.
- **Take the hook out of a shared group only at uninstall.** It lost because a hook left after Disconnect
  is the same defect.
- **Remove the whole shared group.** It lost because the user's hook would go with it.

## Consequences

- After an uninstall with an unreadable kept file Claude Code has no status line until the user sets one.
- A removal can now change a group that the user edited. It takes out only commands that run a Toolcrab
  program with `claude-hook`; a command the user extended (`… claude-hook; echo done`) stays theirs.
- A settings file that is broken or read-only is not changed in either mode. The uninstall then fails
  for this item and names the keys to delete by hand.

## Code

- `crates/toolcrab/src/agents/status_bridge.rs`: `Unreadable`, `Removed`, `Line`, `remove_with`,
  `plan_remove`, `without_hooks`, `hook_marks`.
- `crates/toolcrab/src/agents/jsonc.rs`: `remove_item`.
- `crates/toolcrab/src/agents/connect.rs`: `disconnect_each`.
- `crates/toolcrab/src/uninstall.rs`: `remove`.
- `packaging/windows/toolcrab.iss`: `CleanUp`.
