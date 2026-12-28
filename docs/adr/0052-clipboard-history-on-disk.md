# 0052. The clipboard history never loses or keeps entries by accident

- Status: Accepted
- Date: 2026-12-28

## Context

The history is a JSON file with image and formatting files beside it. How a damaged file is kept is
in [ARCHITECTURE.md, section 10](../../ARCHITECTURE.md#10-configuration-and-data). The history loads
on the watcher's thread while commands may already change it.

## Decision

**A damaged history**

- When the damaged file could be neither moved nor copied aside, it stays where it is and is never
  saved over: saving is off for this run.
- The loaded entries and whether they may be saved are set under one hold of the history lock, so no
  change sees a loaded history that cannot be saved.
- `clear` saves `history.json` even when it removed no entry, if unread entries were kept aside. The
  load may have failed to save the file again. It would still hold the unread entries, and they
  would come back after `clear` deleted their kept copy.

**Entries**

- Formatting files have a name of their own for each copy. When the same content is copied again,
  only one set is kept, and the files of the other are returned as orphans to delete.
- When a likely password is held back, the user is told "not saved". So an earlier plain copy of the
  same text leaves the history too. This does not happen on Toolcrab's own write, which is the user
  choosing that entry.
- A style that turns bold off wins over the bold tag it stands on. Google Docs wraps a whole copy in
  such a tag.

## Consequences

- With a damaged file that cannot be moved, new copies are gone after a restart.
- Code that merges entries must return the files it does not keep, or they stay on the disk.
- `clear` must keep its order: save first, then delete the kept copy.

## Code

- `toolcrab_clipboard/src/service/mod.rs`: `Worker::run`, `Worker::record`,
  `ClipboardService::clear`.
- `toolcrab_clipboard/src/service/history.rs`: `History::insert`, `remove_unmarked_same`.
- `toolcrab_clipboard/src/service/formatting.rs`: test `the_other_tags_and_inline_styles`.
