# 0047. A first reading waits for the macOS privacy question without a limit

- Status: Accepted
- Date: 2026-12-28

## Context

macOS asks the user at the first listing of a guarded folder and holds that call until the answer
([ARCHITECTURE.md, section 6](../../ARCHITECTURE.md#6-ui-surfaces), "The question of macOS"). A
walk that gives no sign of life for some time normally counts as not answering.

## Decision

- The first reading of a folder that macOS may ask about has no time limit at all, neither for
  its first sign of life nor between two signs. The question can come for a folder deep below the
  root, after many signs of life.
- The walk tells about a guarded folder in the filter, just before the folder is queued, and not
  when the crate lists it. Between the two the folder waits in a queue for as long as other
  folders are read.

## Consequences

- A slow answer of the user does not turn into the state `NotAnswering`.
- If the disk itself stops answering during such a first reading, the walk does not end by time.
- The limit applies again to every later reading, and to folders macOS does not guard.

## Code

- `toolcrab_launcher/src/service/files/service.rs`: `Files::read`, `Queued::may_ask`,
  `Files::list_first`.
- `toolcrab_launcher/src/service/files/walk.rs`: `Finder::item`, `Finder::before_listing`; test
  `without_a_first_limit_the_first_sign_may_take_any_time`.
