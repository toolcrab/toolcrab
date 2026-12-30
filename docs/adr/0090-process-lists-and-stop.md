# 0090. Stopping a process never trusts an old list

- Status: Accepted
- Date: 2026-12-28

## Context

The process and port lists come from a sampler that runs only while a view holds its lease
([ARCHITECTURE.md, section 9](../../ARCHITECTURE.md#9-polling-threads-and-state)). A list can
therefore be a sample old. The views can also hold the rows drawn last.

## Decision

- A stop by port checks again that the process still listens on the port, and that it is the same
  run, before it acts.
- `ProcessesFeature::prepare` leaves a stop out: it reads the lists as they are now, not a reading
  that another call left.
- A one-off CPU reading measures the second reading against the first one itself. The sampler,
  waking without a lease, may clear the stored times in between.
- A new filter shows its rows at once, whether the list is held or not.
- An open stop holds a list only while a row of that list shows it, so that a question left open in
  one view does not stop the other view from updating.

## Consequences

- A stop can be refused although the list on screen still shows the process. The user looks again
  and repeats it.
- A new command that acts on a process must not go through `prepare`.

## Code

- `crates/toolcrab_processes/src/lib.rs`: `stop_value`, `ProcessesFeature::prepare`.
- `crates/toolcrab_processes/src/service/mod.rs`: `Shared::read_now`.
- `crates/toolcrab_processes/src/ui/mod.rs`: `ProcessesSection::new`.
- `crates/toolcrab_processes/src/ui/logic.rs`: `shows_a_stop`.
