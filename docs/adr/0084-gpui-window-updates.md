# 0084. Changing a window from its own events, and stale tooltips

- Status: Accepted
- Date: 2026-12-28

## Context

GPUI runs a click handler inside an update of the clicked window. During that update the window
cannot be closed or resized. The tooltips of a panel live in a helper window and hide when the
panel's body frame changes. A list that was not drawn in a scrolling box has no measured size.

## Decision

- Work that closes, resizes or changes the page of a window which may have sent the click is
  deferred until the update ends: the dictation panel stepping aside for Settings, the Expand
  button of a review, and the button that opens another page of the settings window.
- When the content of a panel changes, its tooltip is hidden by an explicit call. The frame can
  stay the same while the buttons under it change (a new phase of the dictation panel) or the whole
  view is new (the text window shown for other text).
- A new replacement is scrolled into view only when the list is long enough to be boxed
  (`MINE_UNBOXED`). A shorter list has nothing to scroll and no size to reveal by.

## Consequences

- Deferred work runs after the event, so the handler cannot use its result.
- A new panel that changes its buttons without changing its frame needs the same call to hide the
  tooltip.

## Code

- `crates/toolcrab_dictation/src/ui/panel.rs`: `step_aside`, `PanelView::review`,
  `PanelView::follow`.
- `crates/toolcrab_processes/src/ui/contract.rs`: `ProcessesFeatureUi::settings_page`.
- `crates/toolcrab_text/src/window.rs`: `show`.
- `crates/toolcrab_dictation/src/ui/replacements.rs`: `Form::sync`.
