# 0061. A changed list keeps its heights and its place

- Status: Accepted
- Date: 2026-12-28

## Context

GPUI's list state learns of a change as a splice: a range of rows replaced by a number of new ones.
It drops the measured heights of the spliced rows, counts a row without a height hint as 0 px until
it is built, and moves a scroll anchor inside a splice to the splice's start, without its offset.

## Decision

`Rows` turns a change into splices that lose as little as possible:

- When one run of rows went and others came at the end, as in a log that drops its oldest lines, it
  makes two splices. They keep the measured heights of the rows after the run. One splice would drop
  them all.
- After a splice the rows get the height hint again, so new rows count in the scroll range before
  they are built.
- When the row at the top of the view was inside a splice and still exists, `sync` scrolls back to
  it.
- `set_focus_handle` splices its own row, so it saves the scroll position before and restores it
  after.

## Consequences

- Any new splice in `Rows` has to restore the anchor and the height hints, or the list jumps.
- A merge of the two splices into one looks simpler and brings the jump back for logs.

## Code

- `toolcrab_ui/src/rows.rs`: `Rows::sync`, `Rows::set_focus_handle`.
