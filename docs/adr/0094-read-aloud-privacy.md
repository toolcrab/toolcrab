# 0094. Read aloud hides the length and place of the user's text

- Status: Accepted
- Date: 2026-12-28

## Context

[ARCHITECTURE.md, section 8](../../ARCHITECTURE.md#8-dictation-speech-and-text-models) sets the
rule: no answer, log line or status carries the text, and an agent never learns whether a reading
runs or found no room. Some values that look harmless still tell about the text or the user.

## Decision

- The unit number of `read_aloud.seek` is a place in the user's text, so its arguments stay out of
  the log.
- The status given to an agent leaves out `no_room`, which comes and goes with the user's
  readings.
- How long a reading runs follows the length of the text, so an agent's status does not show that
  a reading runs.

## Consequences

- A new status field or command argument needs the same question: does it change with the user's
  text or readings? If so, it is hidden from agents and from the log.

## Code

- `crates/toolcrab_read_aloud/src/lib.rs`: `ReadAloudFeature::commands`,
  `ReadAloudFeature::handle`.
