# 0065. When the app presses another app's Copy

- Status: Accepted
- Date: 2026-12-28

## Context

Some apps give no selected text but offer their own Copy. The `PressEngine` presses it and reads the
clipboard; its mechanics are under Selections in
[ARCHITECTURE.md, section 6](../../ARCHITECTURE.md#6-ui-surfaces). While a press is awaited, its mark
makes the clipboard watcher and copy on select wait. The user may start a new gesture at any time.

## Decision

- A click on the pill presses Copy whatever the clipboard holds: a click is the user's own ask. The
  conditions on the clipboard are for presses that nobody asked for.
- `PressEngine::fetch` checks for the copy from the start and does not go through `first_wait`, so a
  newer gesture ends the mark at once. Copy on select waits for that mark only briefly.
- Copy on select drops a press it awaits as soon as a new gesture comes. A copy that arrives after
  the gesture is told as the user's anyway.

## Consequences

- A slow app's copy that comes after a newer gesture lands in the history as the user's copy.
- A wait added to the start of `fetch` would make copy on select skip selections.

## Code

- `toolcrab/src/pill/act.rs`: `Clicks::fetch`.
- `toolcrab_core/src/selection/press.rs`: `PressEngine::fetch`.
- `toolcrab_clipboard/src/service/select_worker.rs`: `SelectionCopier::start`.
