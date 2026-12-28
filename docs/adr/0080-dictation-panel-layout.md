# 0080. The dictation panel keeps its controls in place

- Status: Accepted
- Date: 2026-12-28

## Context

The dictation panel changes while the user looks at it: a paused line, a countdown, a language
hint, a live draft, buttons that come and go. A control that moves under the pointer gets a wrong
click. After a resize, macOS can still show a frame from before it.

## Decision

Horizontal room:

- The paused line takes the free room, so its text never moves the controls after it.
- The holder around the automatic-actions button shrinks as the button did. A long label is cut and
  does not push the row.
- The left actions of a review are fitted beside the widest right group, so they stay put as a
  countdown ends.
- The row is laid out for the widest Translate button (two letters), so the label does not flip as
  the target changes.
- The room of the Continue button stays while the button hides for a moment.

Vertical room:

- The recording panel uses fixed heights from the bottom. In a window shorter than `panel_size` the
  suggestion and the draft give way at the top, never the control row. An old frame that macOS
  holds to the bottom edge then has the row in place. The clear room for the open menu
  (`Above::menu`) lies over the box.
- The live draft is anchored to the bottom of a box that clips, so the newest words stay in view.

Placement:

- The "After stopping" choice is for the next dictation. It stands in the top row, apart from the
  buttons for this one.
- The answer of an action is drawn over the text field and does not replace it. The field keeps the
  focus, so Escape still closes.

## Consequences

- A new state of the panel must reserve the room of its widest form.
- Some room stays empty while a button is hidden.
- A field that is removed while an answer shows would break Escape.

## Code

- `crates/toolcrab_dictation/src/ui/panel.rs`: `PanelView::recording`, `PanelView::auto_control`,
  `PanelView::review`, `PanelView::content`.
