# 0030. A duck fades each app from its own volume, once its tap runs

- Status: Accepted
- Date: 2026-12-28

## Context

While Toolcrab listens or reads aloud, it lowers other apps
([ARCHITECTURE.md, section 6](../../ARCHITECTURE.md#6-ui-surfaces), "Ducking"). The fade is one
ramp for all apps. An app without a volume tap needs one first, and making it takes time.

## Decision

- Apps that play get their taps first. The clock of the ramp starts only once they run
  (`Ramp::waiting`), and no gain is written while they are made.
- A tap that is made for the ducking after the ramp began starts at the app's own volume and has a
  fade of its own (`Ramp::factor_joined`).
- A tap that is made again, for a new device or new processes, keeps the fade it had.
- When the service stops, its taps are gone and nothing is lowered, so the ramp goes back to idle
  with the same lengths. A later start gets the held level again.

## Consequences

- No app jumps to the low level, and the fade is not half over when the first tap runs.
- The fade starts later by the time it takes to make the taps.
- `duck_joined` must keep an app's entry over a rebuild of its tap, or the app fades again.

## Code

- `toolcrab_audio/src/service/duck.rs`: `Ramp`.
- `toolcrab_audio/src/service/mod.rs`: `Controller::run` (`Duck`), `Controller::create`,
  `AudioService::drop`.
