# 0063. Panels take the keyboard without activating the app

- Status: Accepted
- Date: 2026-12-28

## Context

The popover, the launcher window and the island are panels that never activate the app. Which of
them may show, and how a panel behaves during a question of macOS, is in
[ARCHITECTURE.md, section 6](../../ARCHITECTURE.md#6-ui-surfaces). macOS adds two traps: an inactive
app keeps its main window, and a click in the menu bar takes the key status from no window.

## Decision

- **One at a time.** Only one of the popover, the launcher window and the island shows. Hover waits
  while another is open, and an island opened by a click or the hotkey closes the other.
- **Two signals close a panel**: the loss of the keyboard, and any press outside it. The second is
  needed because a click in the menu bar takes no key status.
- **An explicit close.** The popover's button that opens the main window also closes the popover
  itself. It does not rely on deactivation, as a popover that is not key would stay open.
- **Taking the keyboard back** after a hold works as at the opening: the panel takes the keyboard
  without making its app active.
- **The main window activates the app** in `show`, because the tray, the popover and the island it
  is called from never do.
- **`main_window::is_active` also asks whether the app is active.** On macOS GPUI's `active_window`
  is the app's main window, which it may keep while inactive.

## Consequences

- A new control that leads out of a panel must close the panel itself.
- `cx.active_window()` alone does not tell that the user is in our window.

## Code

- `toolcrab/src/panel_closing.rs`: `ClosingWatch::following`, `takes_keyboard_back`.
- `toolcrab/src/popover.rs`: `Popover::render`.
- `toolcrab/src/island.rs`: `sync`.
- `toolcrab/src/main_window.rs`: `is_active`, `show`.
