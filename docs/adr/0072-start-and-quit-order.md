# 0072. The order of steps at start and quit

- Status: Accepted
- Date: 2026-12-28

## Context

The start of the app and its end are sequences of calls where a wrong order compiles and mostly
works. The binary is also the CLI, the MCP server and the command Claude Code runs for its status
line and hooks. The IPC socket is the single-instance lock
([ARCHITECTURE.md, section 5](../../ARCHITECTURE.md#5-command-flow)).

## Decision

At start, in this order:

1. The Claude Code bridge is answered before any log or GUI set-up, because Claude Code runs it on
   every status line and hook. Only the panic hook comes earlier.
2. The key bindings of the features and windows are registered after `gpui_component::init`, so
   they win over those of its search field.
3. The user's themes folder is read once in `theme::init`. `theme::watch` reads it again, but only
   after the first window may have drawn. Without the first read the default theme would flash.
4. The IPC socket is taken before the features start. It is how a second instance notices the first
   one, before it starts a second clipboard watcher. Commands are handled only once the start
   callback returns, and by then the features exist. A second instance leaves here with a plain exit
   and a status. Nothing that needs the quit steps may start before this point.
5. The features' UI models are installed before the first registry sync, so they also hear about
   the initial load.
6. The selection pill starts wherever the platform allows it, also when Copy on select does not run:
   the selection hub and the press engine need nothing that Copy on select starts.

At quit:

1. The features stop first.
2. What a paste put back on the clipboard is released after the clipboard history stopped, so the
   history does not record the release as a copy.
3. The IPC server stops last. A new instance, for example after an update, starts once the socket is
   free, so everything before this step is done by then.

## Consequences

- A new step at start or quit needs a place in this order, not just a line at the end.
- Anything after `ipc::stop` could run beside the next instance.
- The themes folder is read twice at each start.

## Code

- `toolcrab/src/main.rs`: `main`.
- `toolcrab/src/features.rs`: `start_features`, `starts_the_pill`.
- `toolcrab/src/theme.rs`: `init`, `watch`.
- `toolcrab/src/ipc.rs`: `start`, `stop`.
