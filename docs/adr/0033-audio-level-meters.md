# 0033. Level meters start after the volume taps and fail silently

- Status: Accepted
- Date: 2026-12-28

## Context

A volume tap measures the level of its app. An app without one gets a passive meter tap while the
mixer is shown. On the real system one permission for audio capture covers both kinds of taps.

## Decision

- `reconcile_meters` runs after all volume taps of a plan have started or stopped. An app whose
  volume tap just started loses its meter only then, so starting and stopping a meter never comes
  near the start of the volume tap. An app whose volume tap just went gets its meter back while it
  plays.
- A meter that cannot start gives no notice in the window. The row just shows no level. It is
  logged and tried again after a growing wait.
- In tests, `FakeSource` refuses meters too when it refuses volume taps, as the system would.

## Consequences

- For a moment an app can have both taps.
- A row without a level can mean a meter that failed; the log tells.
- A fake that refuses only one kind of tap shows a state that a missing permission never causes.

## Code

- `toolcrab_audio/src/service/mod.rs`: `Controller::reconcile`, `Controller::reconcile_meters`.
- `toolcrab_audio/src/service/meters.rs`: `plan_meters`, `retry_delay`.
- `toolcrab_audio/src/lib.rs`: `tests::FakeSource::start_meter`.
