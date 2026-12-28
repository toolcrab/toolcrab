# 0032. A held key does one thing in the mixer

- Status: Accepted
- Date: 2026-12-28

## Context

A key often moves the focus or closes a part of the mixer. Its repeats then reach what has the
focus next. gpui does not always tell a repeat: it never sets `is_held` for Delete and Backspace
on macOS, nor for any key on X11.

## Decision

- A key that has done its work is spent (`KeyGuard::spend`), and its repeats do nothing until it
  is pressed anew. Escape closes one thing per press: the open line, then the list or the cell's
  popover, then what is around the mixer.
- The guard learns of keys through `cx.intercept_keystrokes`. A key listener hears no key that
  runs an action.
- Delete and Backspace remove one point of the graph per press. A repeat is known by `is_held` or
  by the time since the last key down (`REPEAT_GAP`).
- Enter on a point moves the focus to the buttons of its kind. Held key downs are cancelled on
  that line, so the release of the same Enter presses no button.
- The name field of a preset sits in a box that takes the Enter action and does nothing with it.
  Passed on, the key would reach the field as text and replace what is selected.

## Consequences

- `is_held` alone is never enough; a new key that must not repeat needs the time or the guard.
- The empty handler around the name field looks useless and must stay.
- Two presses of Delete without a release heard between them count as one within `REPEAT_GAP`.

## Code

- `toolcrab_audio/src/ui/mod.rs`: `KeyGuard`, `MixerSection::new`.
- `toolcrab_audio/src/ui/eq_presets.rs`: `render_edit_list`, `cell_popover`, `render_name_form`.
- `toolcrab_audio/src/ui/graph_view.rs`: `GraphView::remove_key`, `GraphView::controls`,
  `REPEAT_GAP`.
