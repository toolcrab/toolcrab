# 0011. macOS offers no per-app playback and no output level

- Status: Accepted
- Date: 2026-12-28

## Context

[ARCHITECTURE.md](../../ARCHITECTURE.md#capability--os) lists what macOS does not offer. This record
adds the reasons for two of these.

## Decision

- **Per-app playback** is absent: macOS has no public way to command one app's player.
- **The output level** is absent: it would need a process tap on everything that plays. The
  microphone level is offered, because it asks for the microphone only.

## Consequences

- The UI and the agents do not offer these two functions on macOS.
- A future public API for either is the reason to look at this again.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `capabilities.rs`: `probe`.
