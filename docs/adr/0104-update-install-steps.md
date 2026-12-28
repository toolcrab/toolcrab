# 0104. Update states, cancels and leftover files

- Status: Accepted
- Date: 2026-12-28

## Context

The update worker downloads, checks and installs a new version ([ARCHITECTURE.md, section
9](../../ARCHITECTURE.md#9-polling-threads-and-state), "Update worker"). In the state `Installing`
the program may quit. Queued cancels are counted, and the last handled one resets the cancel flag.

## Decision

- A requested restart stays in `Ready` until the install plan reports. `Installing` lets the
  program quit, so it must not come earlier.
- Dropping the worker adds one cancel that is never handled, so that no queued cancel resets the
  flag before the thread ends.
- A finished AppImage left from before is never taken over; only a whole `.part` is. The other
  install kinds do take over a finished file.
- `unpack` removes the quarantine mark from the unpacked macOS bundle. Our own download carries
  none, but a mark inside the zip would make macOS ask "downloaded from the Internet" at the
  restart.

## Consequences

- The cancel count is never back at zero after the drop. That is intended.
- A test that puts a finished file in place must use the `.part` name for an AppImage.

## Code

- `crates/toolcrab_update/src/machine.rs`: `step`.
- `crates/toolcrab_update/src/service/mod.rs`: `Worker::drop`.
- `crates/toolcrab_update/src/service/tests.rs`:
  `a_cancel_while_a_finished_file_is_checked_removes_it`.
- `crates/toolcrab_update/src/bundle.rs`: `unpack`.
