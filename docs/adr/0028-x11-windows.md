# 0028. X11 panels and windows that vanish

- Status: Accepted
- Date: 2026-12-28

## Context

Under X11 a window manager decides about place, size, stacking and focus, and it takes a window on
at a moment the app cannot choose. Windows of other apps can be destroyed between two requests,
and X11 reports that later as an error event.

## Decision

**A floating panel (`finish_panel`)**

- The window states are written as a property and sent as messages. The window manager reads the
  property if it has not managed the window yet; the messages change the state if it has.
- `finish_panel` waits for `WM_STATE` before it sends messages, because a window manager ignores
  messages about a window it has not taken on yet.
- The size is set as well as the position. A window that loses its title bar after mapping keeps
  its outer size.
- `_NET_WM_USER_TIME` is set to the X server's present time. A time newer than the focused
  window's lets the window manager focus the panel when it shows it, after its first frame,
  instead of giving the focus back.

**Vanished windows**

- After a large transfer, the clipboard owner stops watching the requestor's window without
  checking the answer. A requestor that is gone answers with an error event, which is dropped.
- Overlay calls share one connection. `run_overlay` drains it before each call: what is there are
  errors of earlier requests that nobody waited for.
- When the active window is gone before its process is read, `active_window_pid` gives no process,
  not an error.

## Consequences

- Opening a panel waits for the window manager.
- Errors of unchecked overlay requests are never seen. A request whose failure matters must wait
  for its reply.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `linux/x11.rs`: `finish_panel`, `run_overlay`, `active_window_pid`.
- `linux/clipboard.rs`: `Serving::finish`.
