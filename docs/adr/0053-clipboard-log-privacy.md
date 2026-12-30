# 0053. What the logs leave out about the clipboard

- Status: Accepted
- Date: 2026-12-28

## Context

The user can read the agent log, and the app log goes into error reports. A log line about the
clipboard can give away what the user copied or works with even when it holds no copied text. The
log rules are in [ARCHITECTURE.md, sections 5 and 6](../../ARCHITECTURE.md#app-level-commands).

## Decision

- The clipboard commands that name an entry use `LogArgs::Safe`. An entry is named by index or id,
  and both are kept out of the agent log.
- `clipboard.app_rule` uses `LogArgs::Safe` too. A bundle id can say what the user works with, so it
  is left out. The rule word is safe and shows.
- A failure to open or reveal an entry is logged without the system's error, because the error's
  text may hold a path.

## Consequences

- A log line about a failed opening does not say why it failed.
- A new clipboard command that takes an entry, an app or a path needs the same choice of `LogArgs`.

## Code

- `toolcrab_clipboard/src/commands.rs`: `entry_spec`, `specs`.
- `toolcrab_clipboard/src/ui/mod.rs`: `open_entry`.
