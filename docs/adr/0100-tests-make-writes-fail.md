# 0100. Tests make a write fail with a folder in the way

- Status: Accepted
- Date: 2026-12-28

## Context

Several tests need a write, a rename or a removal that fails on macOS, Linux and Windows alike.

## Decision

The test puts a folder where the file goes:

- An atomic rename onto a folder with something in it fails on every system (the dictation's
  `dictation.json`, the update's AppImage).
- The removal of a file fails when a folder stands at its path (the text model's file).

In the AppImage test the identity recorded at the start stays the recorded one, so the code gets as
far as the rename.

## Consequences

- For a rename the folder must not be empty.
- A test that makes the path writable again must remove the whole folder.

## Code

- `crates/toolcrab_dictation_service/src/testing/tests.rs`:
  `an_edit_that_cannot_be_written_is_an_error_and_leaves_the_dictation_as_it_was`.
- `crates/toolcrab_dictation_service/src/testing/tests/review.rs`: `unwritable`.
- `crates/toolcrab_text/src/lib.rs`: `a_failed_deletion_shows_in_the_status`.
- `crates/toolcrab_text_service/src/service/tests.rs`:
  `a_failed_deletion_stays_in_the_status_until_a_delete_or_download_of_it_or_a_stop`.
- `crates/toolcrab_update/src/service/tests.rs`:
  `a_rename_that_fails_is_install_failed_and_clears_pending`.
