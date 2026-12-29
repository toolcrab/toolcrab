# 0114. Known limit: there is no native Wayland backend

- Status: Accepted
- Date: 2026-12-29

## Context

On Linux the clipboard watch and the overlay windows (the island) are written for X11 only. On a
Wayland desktop they work through XWayland or not at all:

- **The clipboard watch** needs an X server with XFIXES. A Wayland session without XWayland has no
  clipboard history.
- **Overlay windows** need our windows to be X11 windows. On GNOME they are, through XWayland,
  because GNOME lets no Wayland client place its windows or keep them on top. On other Wayland
  desktops, such as KDE and sway, our windows are native Wayland windows, so there is no island.

## Decision

Toolcrab has no native Wayland code for these two functions. The probe reports them absent where X11
cannot serve them, and the UI hides them. The owner accepted this limit on 2026-12-29.

It is not fixed now because it is a second backend for both functions, and GNOME would gain nothing
from it: GNOME offers neither the layer shell nor clipboard data control. There XWayland stays the
only way.

The proper fix is a backend for the desktops that have the protocols:

- the clipboard watch through the `wlr` or `ext` data-control protocol;
- overlay windows through `wlr-layer-shell`.

`pasteboard_support` and `overlay_windows_for` then answer by the protocols the compositor offers.

## Consequences

- KDE and sway on Wayland have no island. Without XWayland no Wayland desktop has the clipboard
  history.
- We look again when GNOME offers one of these protocols, when a desktop we support ships without
  XWayland, or when users of KDE or sway ask for the island.

## Code

- `crates/toolcrab_platform/src/linux/session.rs`: `backend`.
- `crates/toolcrab_platform/src/linux.rs`: `pasteboard_support`, `x11_reachable`,
  `overlay_windows_for`.
