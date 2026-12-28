# 0099. Speech is sampled with a t_shift of 0.03

- Status: Accepted
- Date: 2026-12-28

## Context

The engine's `t_shift` sets how late in the sampling steps it commits to tokens; lower is later.
Its default is 0.1. Measured at 16 steps, 0.1 mis-voices words in about one take of ten, 0.03 in
about one of a hundred.

## Decision

Every unit is voiced with `T_SHIFT` = 0.03.

## Consequences

- The numbers hold for 16 steps. A change of the step count needs a new measurement.
- An engine update that changes its default does not change our value.

## Code

- `crates/toolcrab_tts/src/tier.rs`: `T_SHIFT`, `GPU_STEPS`.
