# 0064. Placing and sizing panels and the island

- Status: Accepted
- Date: 2026-12-28

## Context

Panels and the island get their final frame from the platform layer after GPUI created the window.
GPUI and the OS do not agree on when a new frame counts: macOS places a window on the next turn,
Windows reports the new size synchronously, and a resize of an open window can show an old picture.

## Decision

**First frame**

- On macOS a panel and the island are created hidden. The platform call that places them
  (`set_panel_frame`, `set_overlay_frame`) shows them, so they do not appear at GPUI's first spot.
- The popover's place is computed on the display under the icon and then handed to GPUI in the
  backend's global coordinates (on macOS relative to the primary display), as GPUI expects.

**Later changes**

- After `panel::put` places a window, it calls `window.bounds_changed` itself, except on macOS.
  Windows reports the size while this update holds the app, so GPUI's resize handler cannot run and
  the old size would stay in the layout. On macOS the handler runs on the next turn.
- The popover's height is set only when it opens. Resizing it while open drew one frame of the old
  picture scaled to the new size, because the resize came after that frame's layout.
- The island does resize on a tab switch, with its size spring. It hugs the shown section, unlike
  the popover, which keeps one height for all tabs.
- A change of the strip's thickness updates only the pointer zone. Placing the island's window again
  would move it on Windows.

**Motion**

- The island sets `inactive_frame_interval: None`. Its panel never becomes active, and GPUI's limit
  for inactive windows (about 30 fps) would make the motion stutter.

## Consequences

- A panel on macOS that is never placed stays invisible.
- A popover section that grows while it is open must scroll.
- A change here needs a look on macOS and on Windows: each rule exists because of one of them.

## Code

- `toolcrab_ui/src/panel.rs`: `open_window`, `put`.
- `toolcrab/src/popover.rs`: `open`.
- `toolcrab_island/src/ui/mod.rs`: `Island::open`, `Island::set_strip_thickness`,
  `IslandView::wanted_content_height`.
