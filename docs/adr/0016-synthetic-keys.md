# 0016. Pasting by key press and hotkeys made of modifier taps

- Status: Accepted
- Date: 2026-12-28

## Context

Toolcrab pastes by sending the paste shortcut to the app in front, often while the user still holds
the keys of a hotkey. A hotkey can also be a double tap of a modifier. The keyboard, the layout and
the system each get in the way.

## Decision

**Paste**

- On macOS the event's flags are set to ⌘ only. Modifiers that the user still holds must not turn
  it into another shortcut.
- On Windows "no foreground window" counts as Toolcrab still having the focus. It is the hand-off
  after the popover hides, when a paste would reach no one. The wait for the next app is bounded.
- On Linux `paste_keys_for` reads the number of layout groups from the X core mapping, which does
  not state it. An empty second group is no group. A repeat of group 1 needs no special case: it
  has `v` exactly when the first has.

**Modifier taps on Windows**

- Fn has no virtual key. The keyboard handles it itself and Windows never reports it, so a double
  tap of Fn cannot be a hotkey.
- A double Alt tap is never suggested: a lone Alt tap opens the menu bar.

## Consequences

- On Windows a paste can wait up to its limit when no app takes the focus.
- New hotkey suggestions for Windows must not use a lone Alt.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `macos/paste.rs`: `paste_into_frontmost`.
- `windows/keys.rs`: `focus_is_ours`, `tap_key_codes`.
- `linux/remote_desktop.rs`: `paste_keys_for`.
- `os_words.rs`: `WINDOWS`.
