# 0083. Working around limits of gpui-component

- Status: Accepted
- Date: 2026-12-28

## Context

The UI uses menus and button groups of the gpui-component library. Three of their limits affect the
dictation.

## Decision

- `DropdownMenu` takes no offset, and the menu of the automatic actions must open away from its
  button. `auto_control` therefore holds the `PopupMenu` itself in a `Popover`, as `DropdownMenu`
  does: built once per opening, dropped when it is dismissed.
- The library keeps the type of its menus' Cancel action private. The panel's Escape builds the
  action by its registered name (`MENU_CANCEL`) to learn whether a menu is open.
- `ButtonGroup::on_click` hears the mouse only. The handlers of the command kinds stand on the
  buttons, so the keyboard works too.

## Consequences

- If an update of the library renames the Cancel action, it cannot be built. No error shows, and
  Escape no longer sees the open menu. Check this at every update.
- Remove a workaround when the library offers the missing part.

## Code

- `crates/toolcrab_dictation/src/ui/panel.rs`: `PanelView::auto_control`, `PanelView::escape`,
  `MENU_CANCEL`.
- `crates/toolcrab_dictation/src/ui/voice_phrases.rs`: `command_form`.
