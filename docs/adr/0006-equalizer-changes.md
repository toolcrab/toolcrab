# 0006. The equalizer changes curves without a jump and without clipping

- Status: Accepted
- Date: 2026-12-28

## Context

The equalizer runs on a real-time audio thread and its curve can change while sound plays.
"Real-time audio" in [ARCHITECTURE.md](../../ARCHITECTURE.md#9-polling-threads-and-state) describes
the glide, the preamp and why a cut shelf needs one. This record keeps the rules of the edge cases.

## Decision

- The preamp is worked out only when a band can raise the curve: a boost, or any shelf. The rounded
  coefficients of a shelf are slightly off at a high sample rate, so a shelf that only cuts counts
  too.
- When the equalizer starts from bypass, the preamp and the coefficients are set at once. Nothing
  filtered is heard yet, and the crossfade alone brings the curve in.
- A band that leaves the curve stays active for one buffer after the glide has ended, so that the
  filter's state has run out.

## Consequences

- A curve of cut peaks only plays with a preamp of 1 and skips the search for the peak.
- A new band kind must be judged for `raises`.
- Dropping a band in the buffer where its glide ends would cut off what is left in the filter.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `equalizer.rs`: `Equalizer::set`, `Equalizer::process`.
