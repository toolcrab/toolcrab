# 0062. Work crosses the main thread through channels and tasks

- Status: Accepted
- Date: 2026-12-28

## Context

Features and GPUI entities may be touched only on the main thread. OS callbacks, socket threads and
service threads run elsewhere, or inside AppKit event handling, where GPUI's `cx` is not available.
In the other direction, some OS questions can take long and would freeze every window. The general
rules are in [ARCHITECTURE.md, section 9](../../ARCHITECTURE.md#9-polling-threads-and-state), the
command flow in [section 5](../../ARCHITECTURE.md#5-command-flow) and the ban on blocking work in
[the practices](../practices/performance.md#the-gpui-thread). This ADR keeps the cases behind them.

## Decision

**Into the main thread.** A callback only sends a message into a channel. A GPUI task receives it
and does the work.

- Tray and hotkey callbacks run inside OS event handling, or on the tray's own thread.
- The island's pointer and screen watchers call back inside AppKit event handling.
- The clipboard service calls back on its own thread.
- An IPC socket thread sends each command with a channel for the answer.

**Decisions that need the main thread stay there.** The frame of the menu bar icon can be read only
on the main thread, so the pointer watch of a panel does not judge a press by it. The task does.

**The deadline of a command.** After `MAIN_THREAD_TIMEOUT` the socket thread gives up its ticket and
then looks into the channel once more: a command that finished right at the deadline still has its
answer waiting there.

**Off the main thread.**

- `Feature::prepare` runs on the background executor. A cold CPU reading sleeps between its two
  samples, and the UI must keep running meanwhile.
- `watch_front` asks for the app in front in the background: on X11 this asks the X server.
- `read_caret` runs in the background: it asks the focused app, which may be slow.

## Consequences

- The result of a callback arrives a little later, when the state may have changed.
- A new platform callback must not take `cx` or touch a feature, even if it works on one OS.
- Without the last look into the channel, a client would be told `unavailable` for a command whose
  answer is there.

## Code

- `toolcrab/src/ipc.rs`: `start`, `Ticket`.
- `toolcrab/src/tray.rs`: `start`.
- `toolcrab/src/panel_closing.rs`: `ClosingWatch::new`.
- `toolcrab_ui/src/panel.rs`: `watch_front`, `read_caret`.
- `toolcrab_clipboard/src/ui/mod.rs`: `ClipboardModel::new`.
- `toolcrab_island/src/ui/mod.rs`: `IslandView::new`.
