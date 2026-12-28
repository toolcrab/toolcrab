# 0087. Media buttons read their state when they are drawn

- Status: Accepted
- Date: 2026-12-28

## Context

The Play / Pause button follows whether sound is audible, which only the audio meters know. The
meters run under a lease that a drawn view renews ([ARCHITECTURE.md, section
9](../../ARCHITECTURE.md#9-polling-threads-and-state)). The media keys need a permission that the
user grants in System Settings, outside the app.

## Decision

- `MediaButtons::render` renews the meters' lease, so `audible` is known for every open stream
  while the buttons are drawn.
- A new `MediaButtons` starts with a `drawn_at` in the past. An item created while the strip hides
  it must not hold the lease.
- The permission is read at every draw, so coming back from System Settings shows the new state.

## Consequences

- Setting `drawn_at` to now in the constructor would keep the meters on for a hidden item.
- The permission check must stay cheap, as it runs on every draw.

## Code

- `crates/toolcrab_media/src/ui/mod.rs`: `buttons`, `MediaButtons::render`.
