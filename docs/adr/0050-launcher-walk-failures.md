# 0050. A broken walk must not look like an empty folder

- Status: Accepted
- Date: 2026-12-28

## Context

A walk of a chosen folder replaces the files known from the last one. The `ignore` crate does the
walk, and several failures look like an empty folder or like deleted files:

- After an unmount every item below is just "not found", and the empty mount point is left.
- Windows has codes for a lost share that are `NotFound` too.
- The crate gives no error for a root that went away after its listing, or that is a file.

## Decision

- A walk that found nothing and had an error below the root ends as failed. A folder of which
  only the names can be listed must not look like an empty one.
- `Finder::failed` checks for a lost connection first and for `NotFound` after it. Only a real
  `NotFound` is ignored.
- After the walk the device of the root is compared with the one from the start. If it differs,
  the disk was unmounted and the result is `NotConnected`.
- After the walk the root is listed once more, only to get the error that the crate does not
  report.
- Files are taken in the filter (`filter_entry`) and end there. The crate calls the visitor of
  `run` for each folder after its listing, and for errors. So the visitor only gives signs of
  life, takes errors and forbids downloads for its thread.

## Consequences

- The files known before stay in the index when a disk goes away during a walk.
- Each walk costs one more look at the root and one more start of its listing.
- Code that needs every file belongs in the filter; in the visitor it would see folders only.

## Code

- `toolcrab_launcher/src/service/files/walk.rs`: `Walk::wait_with`, `Finder::item`,
  `Finder::failed`, `read_folders`; tests `a_root_that_is_on_another_disk_at_the_end_fails`,
  `a_missing_root_and_a_file_fail_and_an_empty_root_does_not`,
  `a_lost_connection_below_the_root_is_counted_apart`.
- `toolcrab_launcher/src/service/files/roots.rs`: `is_connection_lost`.
