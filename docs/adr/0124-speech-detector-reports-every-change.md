# 0124. The speech detector reports every change

- Status: Accepted
- Date: 2026-12-29

## Context

While a dictation is paused, `Heard` tells from the loudness whether someone speaks. The recorder
feeds it all the audio that waits in the ring at once. After a delay one read can hold a start and an
end of speech.

## Decision

`Heard::push` returns every new state in order, and the recorder sends one `RecEvent::Heard` for
each.

## Options considered

- **Return only the last state.** The controller ignores a state it already has. Speech that starts
  and ends in one read would arrive as "off" while it is off already: the island would not stir, and
  the sound that reminds of the pause would not play.

## Consequences

- What the user sees does not depend on how the audio is cut into reads.
- A receiver may get "on" and "off" right after each other.

## Code

- `crates/toolcrab_speech/src/heard.rs`: `Heard::push`.
- `crates/toolcrab_speech/src/recorder.rs`: the loop that sends `RecEvent::Heard`.
- `crates/toolcrab_dictation_service/src/lib.rs`: `Controller::heard`.
