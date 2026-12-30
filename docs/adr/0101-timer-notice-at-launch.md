# 0101. A timer that ends at launch still tries the island first

- Status: Accepted
- Date: 2026-12-28

## Context

A timer can end while the app starts: the waiter thread may end it before the island has connected,
so its notice could not be shown.

## Decision

The timer's UI model takes the notices that were not shown and tries the island once more. Only
when that fails does it use a system notification, where those are available.

## Consequences

- Without an island and without system notifications, the end of the timer is only logged, once
  per run.

## Code

- `crates/toolcrab_timer/src/ui/mod.rs`: `TimerModel::with_permission`.
