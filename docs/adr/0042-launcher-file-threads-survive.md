# 0042. The threads of the file search survive a panic and a failed start

- Status: Accepted
- Date: 2026-12-28

## Context

One worker thread reads the chosen folders and calls back the app, whose code may panic. A second
panic that leaves `drop` while the thread unwinds ends the whole app. A search splits its work
over several threads, and the system may refuse to start one.

## Decision

- When the worker ends by a panic, the folder it was reading becomes `NotAnswering`. It is not
  read again at once: a callback that always panics would never let that end.
- The drop guard of the worker calls the callback inside `catch_unwind`, as the callback may
  panic again.
- A search thread that cannot start is ignored. Each thread takes the next free piece
  of the work and the calling thread works too, so the others take its pieces.

## Consequences

- One panic costs the reading of one folder, not the search or the app.
- Every callback added to `Worker::drop` needs its own `catch_unwind`.
- `in_threads` stays correct only while no piece of work is bound to one thread.

## Code

- `toolcrab_launcher/src/service/files/service.rs`: `Worker`, `Worker::drop`,
  `Files::wake`.
- `toolcrab_launcher/src/service/files/find.rs`: `in_threads`.
