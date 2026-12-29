# 0129. The status line bridge is removed only when the user's own line can be put back

- Status: Accepted
- Date: 2026-12-29

## Context

The usage bridge takes the place of the user's status line in Claude Code's settings. The user's
line is kept in a file of Toolcrab's own (`SAVED_FILE`), and a removal puts it back. That file may be
unreadable, not UTF-8, cut short or broken.

After a removal no Toolcrab line is left in the settings, so no later removal looks at the kept file
again. A line that is not put back then is lost to the user, even when the file can be read later.

## Decision

- When Toolcrab's status line is about to be replaced and the kept line cannot be read, `remove`
  changes nothing and returns an error that names the file.
- The file is read only when its line is needed. A broken one does not block a removal when the user
  has set another status line since, or when there is no bridge to take out.
- This holds while the program stays: for Disconnect and `toolcrab disconnect-agents`. At
  `toolcrab uninstall` the bridge goes all the same ([0135](0135-uninstall-takes-the-whole-bridge.md)).
- "Nothing was kept" is only a missing file or `"previous": null`. Every other text that `saved_text`
  does not write is an error, not "nothing".

## Options considered

- **Remove the bridge and report the broken file.** It lost because only a message is left of the
  user's line. A refusal loses nothing and can be repeated once the file is readable.
- **Take a broken file for "nothing kept".** It lost because the user's line goes away and the answer
  is a success.

## Consequences

- While the file stays broken, each removal fails. It works again once the file is repaired, or
  deleted, which means "nothing kept". The error does not say that deleting it helps.
- A refusal does not stop the disconnect of the agent itself, so Claude Code can be disconnected with
  the bridge still in its settings. The error is told then.
- On Windows the uninstaller goes on after such a refusal and shows it, or only logs it when it is
  silent. The bridge's commands then stay in Claude Code's settings after the program is gone.

## Code

- `crates/toolcrab/src/agents/status_bridge.rs`: `remove`, `remove_with`, `saved_previous`,
  `saved_text`.
- `crates/toolcrab/src/agents/connect.rs`: `disconnect_with_bridge`, `disconnect_all`.
- `packaging/windows/toolcrab.iss`: `DisconnectAgents`.
