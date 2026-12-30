# 0012. macOS: questions to other apps are few, short and checked

- Status: Accepted
- Date: 2026-12-28

## Context

The caret, the selection and the Accessibility tree of other apps are read by asking those apps, and
the cursor by asking the window server. A hung app holds the asking thread, and some apps answer
wrongly.

## Decision

**Time**

- `TIMEOUT` is set on the system-wide element. There it is the timeout of every Accessibility call
  of the process, not only of that element.
- When the last watch or hold ends, the tree flags Toolcrab switched on are switched off on a
  thread of their own. A hung app holds each set up to its timeout.
- A plain single press reads the cursor at its first drag, not at the press. Most presses are
  clicks, which never need it. A shift press, a double press and debug logging read it at once.
- A drag asks the app in front up to three questions at its first event: the focused element, its
  marker range and, without one, its character range. They run on a thread of their own, not on the
  thread of the mouse monitor. The same questions come again after the read, but only when the
  result depends on the answer. Each round has 100 ms in all (`BASELINE_BUDGET`). Debug logging
  always asks the second round. It also adds one question to each round, outside the 100 ms and
  under `TIMEOUT`: whether the app's Copy is enabled.

**Wrong or missing answers**

- An empty range has no bounds in some apps. The caret is then taken from the character before it,
  which ends where the caret is.
- Chrome answers "not implemented" when a tree flag is set, yet takes it. After an error `set_on`
  reads the flag back and believes the value.
- `request_accessibility` counts every request that was not granted as "no prompt" and opens the
  settings pane. macOS shows its prompt once per app entry, and whether it showed cannot be read.
- A selected text does not prove that the last drag selected it. A drag with no text cursor at its
  press that read a text from the focused element, whose selection the app told equal at the drag's
  first event and after it, selected nothing. When the app could not be asked in time, or the
  pointer hardly moved after its answer, the text shows as before. The same holds for the offer of
  the app's Copy, because an enabled Copy item proves nothing in an app that keeps it enabled; an
  app that tells no selection keeps the offer. Two other ways were rejected: a list of apps or app
  parts where a drag selects nothing, because each app needs its own entry and a new app shows the
  bug again; and an offer after a drag only when the app tells a changed selection, because apps
  that tell no selection range, for example a chat app where a drag beside the text selects whole
  messages, would lose the buttons.

## Consequences

- A different timeout for one element does not go through `system_wide`.
- Trusting the error of a set would leave a flag on in Chrome with nobody to switch it off.
- The prompt and the settings pane can appear together.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `macos/ax.rs`: `TIMEOUT`, `system_wide`, `Owned::element`.
- `macos/caret.rs`: `caret`.
- `macos/selection.rs`: `MacSelectionHold::drop`, `watch`, `set_on`.
- `select_read.rs`: `selection_shows`.
- `lib.rs`: `request_accessibility`, `request_with`.
