# 0054. Controls in clipboard rows and cards hold their place

- Status: Accepted
- Date: 2026-12-28

## Context

A clipboard row or card is itself a button: a click chooses the entry. It also holds smaller buttons.
Some of them delete, so a control that moves under the pointer can cost data. The general order of
controls is under Row controls in [ARCHITECTURE.md, section 6](../../ARCHITECTURE.md#6-ui-surfaces).

## Decision

**Places**

- A row's buttons are always there but quiet, and come forward on hover and selection. The star of a
  pinned entry stays fully visible, so pins can be seen at a glance.
- Rows past the ninth keep an invisible shortcut hint, so the hint, the star and the delete button
  stay in columns.
- A likely password trades pin, plain copy and "never save" for its own buttons. Its delete button
  keeps the last column, and an empty slot keeps the star's.

**Clear all**

- In the island's cards it sits on the edge away from the paging arrows, so a missed Next does not
  wipe the history. The search field takes the rest of the row.
- It needs a second click. Both of its labels sit invisibly in one grid cell, so arming it does not
  move the search field or slip the button out from under the pointer, which would disarm it.

**Opening is not choosing.** The Open button of a row or a card copies and pastes nothing. The
popover or the island closes, as the user goes on in the opened app.

## Consequences

- A new button in a row needs a slot in every row, or the columns break.
- A new label state of the Clear button must be laid out in the same grid cell.
- The Open button must stop its click, or the row under it also chooses the entry.

## Code

- `toolcrab_clipboard/src/ui/mod.rs`: `ClipboardSection::render_row`, `ClearButton::render`.
- `toolcrab_clipboard/src/ui/cards.rs`: `ClipboardCards::render`, `render_card`.
