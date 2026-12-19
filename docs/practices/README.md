# Practices

How Toolcrab code is kept fast, and which performance techniques the project uses or has
decided against. Read this before you add a feature or change a hot path, so the new code
follows the same rules and needs no rework. The general conventions are in
[ARCHITECTURE.md](../../ARCHITECTURE.md#14-conventions); threads and polling are in
[section 9](../../ARCHITECTURE.md#9-polling-threads-and-state).

## The rule

1. **Measure** first: a number, not a guess (see [measuring.md](measuring.md)).
2. **Isolate** the slow part: one function, one thread, one render.
3. **Optimise** only that part, with the smallest change.
4. **Measure again** with the same tool and the same input. A performance PR states both numbers.

A change that is free and obviously right (an index instead of a clone, a cut before a walk)
needs no number. Anything that costs build time, a dependency or clarity does.

## Files

| File | What it holds |
| --- | --- |
| [performance.md](performance.md) | The rules for new code, by where it runs: audio threads, the GPUI thread, data, waiting |
| [decisions.md](decisions.md) | Techniques in the code or planned, techniques that wait, techniques not used here and why |
| [measuring.md](measuring.md) | Which tool answers which question, the Cargo profiles, a bench skeleton |

## Before you open a PR with new code

- Nothing in an audio callback allocates, locks (beyond `try_lock`), logs or makes a syscall.
- A gain or filter change on an audio thread glides between buffers; it never steps.
- Render and event handlers do no blocking I/O, process spawn, D-Bus call or lock wait.
- Render does not rebuild what it can cache: matching indexes and rows are rebuilt only when the
  model or the query changes.
- Render borrows entries through indexes; it does not clone lists or whole snapshots.
- Long text is cut to what is shown before it is split, mapped or lowercased.
- A sampler or redraw timer runs only while its view is visible (a lease).
- A map update on a repeated path uses the entry API and does not clone a key that exists.
- A top-N uses `select_nth_unstable_by` with an `n < len` guard, not a full sort.
- A waiting thread parks or waits on a condition when nothing can happen; it does not poll.
- A cancel flag is checked often enough that cancel and quit feel prompt.
- A technique listed in [decisions.md](decisions.md) under "Not used here" is not proposed again
  unless its reason stopped being true.
