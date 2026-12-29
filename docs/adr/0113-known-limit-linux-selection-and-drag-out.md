# 0113. Known limit: Linux offers no selection reading and no dragging out of files

- Status: Accepted
- Date: 2026-12-29

## Context

On every Linux session `probe` answers `Support::Absent` for two capabilities:

- `selection_copy`: noticing a finished text selection in another app and reading its text. The
  buttons at a selection, the quick actions and the Selection page depend on it.
- `drag_out`: dragging a file from a row of the launcher into another app.

The UI hides both, so a Linux user meets no dead control. `system_selection` returns `Unsupported`.

## Decision

Both stay absent on Linux. The owner accepted this limit on 2026-12-29.

**Selection reading** is not offered now because the selection features first have to work well on
macOS and Windows. The session limits it too. In an X11 session the selection of every app is the
PRIMARY selection. Under XWayland only the selections of X11 apps are seen, so on a Wayland desktop
most selections would be missed without a word.

The proper fix is to finish and test the selection features on Linux, then to probe for them: offer
`selection_copy` only in an X11 session where the clipboard watch works (an X server with XFIXES).
The earlier reader of the PRIMARY selection (`linux/primary.rs`) was removed on 2026-12-29, because
nothing ran it.

**Dragging out** is not offered now because nobody has tried it. gpui starts a system drag on macOS
and in a native Wayland window. Its X11 window does not, and on GNOME our windows are X11 windows
through XWayland ([0114](0114-known-limit-no-native-wayland-backend.md)).

The proper fix is to try the drag in a native Wayland window (KDE, sway), then to probe by the
protocol of our windows. X11 windows stay without it until gpui can start a drag from them.

## Consequences

- Linux users have no buttons at a selection, no copy on select and no drag from the launcher.
- We look again at selection reading when the selection features work well on macOS and Windows.
- We look again at dragging out when somebody can test on a native Wayland desktop, or when a gpui
  update starts a drag from an X11 window.

## Code

- `crates/toolcrab_platform/src/capabilities.rs`: `probe`, `Capabilities::selection_copy`,
  `Capabilities::drag_out`.
- `crates/toolcrab_platform/src/lib.rs`: `system_selection`.
