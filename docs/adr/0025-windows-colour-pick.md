# 0025. The Windows colour pick owns its hooks and its loupe

- Status: Accepted
- Date: 2026-12-28

## Context

On Windows Toolcrab shows its own loupe and takes the mouse and the keyboard with low-level hooks.
While the hooks are set they swallow clicks for the whole system, so a pick that does not end
blocks the computer.

## Decision

- Hooks and `GetAsyncKeyState` both report physical buttons. `Session::handle` maps every event to
  the logical button before the rules see it, so swapped mouse buttons work.
- The hooks post the end of a pick to their own thread. When the queue is full and the post fails,
  the message loop is ended directly, or the hooks would stay.
- The loupe is left out of screen captures, so that it does not magnify itself. Before Windows 10
  2004 this call fails and the failure is ignored: the loupe never covers its source anyway.

## Consequences

- A failed post ends the pick without a colour.
- The loupe's place must stay clear of the pixels it reads, as older systems depend on it.
- A new way to end the pick must work when nothing can be posted.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `windows/color.rs`: `Session::handle`, `Loupe::new`.
- `windows/loupe.rs`: `logical` and the rules of the pick.
