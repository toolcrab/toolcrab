# 0081. Continuing and closing a dictation review

- Status: Accepted
- Date: 2026-12-28

## Context

A dictation in review can be continued: it records more speech and appends it to the text. The
continuation usually starts from Toolcrab's own panel, with a different app in front than at the
first start, and it ends through the same code as a first recording. The user may have edited the
text in the review field.

## Decision

Continuation:

- The paste target stays the one of the first start, though Toolcrab is in front now.
- A recording that starts in Toolcrab has nowhere to paste and is kept in review. This rule skips a
  continuation: where it was recorded from says nothing about where its text goes.
- A continuation is delivered as its own stop says (`stopped_by`), not as the first stop did.
- A continuation stays in its review, whatever the "After stopping" setting says now.
- The edit field keeps its text while the new words are decoded. The words are in once the review
  waits again, and `sync_field` then brings them with a refill.

An edit from outside the panel (the list, the CLI, an agent):

- The field follows it while the user has typed nothing in the panel since the field last held the
  dictation's text; a typed text wins. Otherwise the next paste, copy or close would save the old
  text over the edit, and a dictation without versions has no undo for that. While an action or a
  continuation runs, the field waits for its end.

Closing:

- An edited text that may not be saved (empty, or still transcribing) is dropped, and the review
  closes. An edit whose save failed keeps the review open.
- A close before the text is ready sets `Quiet::ReviewClosed`, in memory also when the write to
  disk failed. A full disk must not hold the panel open.

## Consequences

- A new rule in `end_with` must say what it does for a continuation.
- After a failed write the closed mark is not on disk, and a restart loses it
  unless a later write saved it.
- Refilling the field while the review is still `Continuing` would lose the new words.

## Code

- `crates/toolcrab_dictation_service/src/lib.rs`: `Controller::end_with`, `Controller::call`
  (`Call::ReviewClose`).
- `crates/toolcrab_dictation_service/src/review.rs`: `Controller::review_continue`.
- `crates/toolcrab_dictation/src/ui/panel.rs`: `PanelView::sync_field`, `PanelView::review`.
- `crates/toolcrab_dictation/src/ui/panel_actions.rs`: `edited_outside`.
