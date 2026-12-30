# 0086. Search in lower case maps back to the original text

- Status: Accepted
- Date: 2026-12-28

## Context

The search in dictations ignores case by searching a lower-case copy of the text. Lower case may
change the length of a character, so a position in the copy is not a position in the original.

## Decision

Both places that show a match keep a map from each byte of the lower-case text to the character it
came from, and cut or highlight the original text through that map.

## Consequences

- Using an offset of the lower-case text directly marks the wrong words, or panics inside a
  character.
- The two functions hold the same idea twice; a fix in one belongs in the other too.

## Code

- `crates/toolcrab_dictation/src/ui/logic.rs`: `matches`.
- `crates/toolcrab_dictation_service/src/filter.rs`: `snippet`.
