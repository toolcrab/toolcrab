# 0014. Overlay windows: glass, resizing and all-or-nothing styles

- Status: Accepted
- Date: 2026-12-28

## Context

The island and other panels are shown over other apps without becoming active. Both AppKit and
Windows treat such windows in ways that break the picture.

## Decision

**macOS**

- Glass panes use the style Regular. The Clear style changes much in a window that is not active.
- While a window is resized, its layer shows the last frame unscaled, held to one edge. GPUI paces
  an inactive window (about 30 fps) and may skip the draw that AppKit asks for in
  `setFrame:display:`; the old frame would then be scaled into the new bounds.

**Windows**

- The subclass that keeps the island from being activated is installed before the window style
  changes. The style marks the window as done, so a failure in the other order would leave a
  half-made window that is never tried again.
- When the window cannot be made layered, the style is undone, the window is hidden and
  `OverlayWindows` is withdrawn for the rest of the run. A layered window without its attributes
  is never drawn, and one that is not layered cannot let clicks through.

## Consequences

- During a fast resize on macOS an edge can show the old size for a frame.
- New setup steps of the Windows overlay go before the style change, or must undo it on failure.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `macos/glass.rs`: `lay`.
- `macos/overlay.rs`: `place_overlay`.
- `windows/overlay.rs`: `set_overlay_frame`.
