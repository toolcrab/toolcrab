# 0058. Global hotkeys are unregistered before new ones are set

- Status: Accepted
- Date: 2026-12-28

## Context

The OS refuses a key combination that is still registered, even when this app holds it. A registered
combination never reaches a window. On some desktops the desktop assigns the keys, not the app.

## Decision

- `bind_hotkeys` first unregisters all old hotkeys and then registers the new set. The other order
  would make a combination that stays in use refuse itself.
- While a settings row records a new combination, the app's own hotkeys are off. Otherwise a press
  of one in use would never reach the row.
- `features::resync` updates the tray menu itself after it binds the hotkeys. Where the desktop
  assigns the keys, nothing was registered again that would refresh the menu.

## Consequences

- For a moment between the two steps the app has no hotkeys.
- The recording must turn the hotkeys on again however it ends.

## Code

- `toolcrab/src/tray.rs`: `bind_hotkeys`.
- `toolcrab/src/features.rs`: `resync`.
- `toolcrab_ui/src/hotkeys.rs`: `listen`.
