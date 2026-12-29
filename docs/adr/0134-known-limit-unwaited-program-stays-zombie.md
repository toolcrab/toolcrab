# 0134. Known limit: a program that no thread waits for can stay a zombie for a while

- Status: Accepted
- Date: 2026-12-29

## Context

On Unix a child process that ended stays in the process table as a zombie until its parent waits for
it. Toolcrab waits for each helper program it starts and leaves running on a small thread of its own.
The system can refuse to start that thread. The program already runs then, so this is no error for
the caller.

## Decision

A program without a thread goes on a list. The next program that is handed to `reap` takes care of
the list:

- With a thread, that thread waits for its own program first and then for every program on the list.
- Without a thread, every program on the list that ended is reaped at once.

Until then a listed program that ended stays a zombie. The owner accepted this limit on 2026-12-29.

It is not fixed now because it needs a refused thread first, and costs one entry in the process table
for each such program.

## Options considered

- **Look through the list at a fixed interval from the app's loop.** It would end the limit, but it is
  steady work for a rare case that costs one table entry.
- **Wait on the calling thread.** It can block the UI for as long as the program runs.
- **Ignore `SIGCHLD`.** It would break every other wait for a child in the process.
- **Start the program through a second process (double fork).** It needs one more process at the very
  moment the system is at its limit.

## Consequences

- When Toolcrab hands over no further program, the zombie stays until Toolcrab quits.
- `spawn_detached_and_check` hands over only a program that still runs at its time limit. One that
  ends before does not clear the list.

## Code

- `crates/toolcrab_platform/src/launch.rs`: `reap_on`, `reap`, `spawn_and_reap`.
