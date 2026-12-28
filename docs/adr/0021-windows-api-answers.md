# 0021. Windows answers that look like errors but are not

- Status: Accepted
- Date: 2026-12-28

## Context

Two Windows queries give a status that is easy to misread: one reports "nothing there" as an error,
the other can ask for more room again and again.

## Decision

- **Media sessions:** when no app plays media, `GetCurrentSession` returns a null session. It comes
  back as an error without a failure code. `Sessions::press` tells it from a real failure by
  `error.code().is_ok()` and answers "no session".
- **GPU load:** the counter's instances can appear between the call for the size and the read,
  which then asks for a larger buffer. `GpuQuery::percent` makes at most three calls, the one for
  the size included, and then gives no value.

## Consequences

- Treating every error of `GetCurrentSession` alike would report an idle computer as a broken
  media service.
- One GPU sample can be missing while many processes start.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `windows/media.rs`: `Sessions::press`.
- `windows/sampler.rs`: `GpuQuery::percent`.
