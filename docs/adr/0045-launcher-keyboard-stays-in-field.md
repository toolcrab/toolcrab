# 0045. The launcher's keys work while its text field has the keyboard

- Status: Accepted
- Date: 2026-12-28

## Context

The user types and moves the selection at the same time, so the search field keeps the keyboard.
The field is `InputState` of gpui-component, and gpui has its own rules for it:

- The field binds the arrow keys, Enter and Escape itself, and the deepest key context wins.
- An action cannot tell whether its key is held.
- An element that tracks focus takes the keyboard at a press of the mouse.
- `set_value` emits no change event; only the user's change does.

## Decision

- The section binds its keys twice: for its own context and for `LauncherSection > Input`.
- Enter is bound to `NoAction`, and `on_key_down` of the section opens the tile. There a held key
  is known, so it does not open one tile after another.
- `on_key_down` stops an Enter also when it does nothing with it. Unhandled, macOS may hand a held
  Enter to the field as text.
- A left press anywhere in the section focuses the field and calls `prevent_default`. Else the
  focusable surface around the section takes the keyboard.
- The folder card calls `prevent_default` in `on_any_mouse_down`. gpui runs that before the
  listener that would give the card the keyboard.
- Code that sets the text itself (`replace_text`, `clear`) also starts the search itself. The
  subscription to `InputEvent::Change` hears only the user.

## Consequences

- A new key of the section needs both bindings, or it works only while the field is not focused.
- A new call of `set_value` without `search_for` leaves the results of the old text.

## Code

- `toolcrab_launcher/src/ui/mod.rs`: `init`, `LauncherSection::new`, `replace_text`, `clear`,
  `render`.
- `toolcrab_launcher/src/ui/card.rs`: `LauncherSection::render_card`.
