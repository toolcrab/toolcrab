# 0082. Replacements, voice phrases and tags load through the rules of the UI

- Status: Accepted
- Date: 2026-12-28

## Context

Replacements, voice phrases and tags are JSON files that a user can edit by hand. An app update can
also add a built-in phrase that a user had saved. Toolcrab can learn a replacement from an edit of
the text.

## Decision

- `Controller::load` passes each saved replacement and voice phrase through the same `add` as the
  UI. A file edited by hand keeps only what `add` takes.
- `PhraseError::Twice` at load is not logged: the phrase already says this command (built in
  meanwhile, or saved twice), so nothing is lost. Other errors are logged and the phrase is
  skipped.
- Tag ids that no tag has are pruned from the dictations at load. The files change at their next
  write, not at the start. The ids are remembered in `stale`, so
  that a new tag does not get one of them.
- `replacements::learn` offers a replacement only for one changed run of words. A word kept inside
  the run splits it into separate changes, and nothing is offered.

## Consequences

- A stricter rule in `add` also drops saved entries at the next start.
- A refused replacement is skipped without a log line.

## Code

- `crates/toolcrab_dictation_service/src/lib.rs`: `Controller::load`.
- `crates/toolcrab_dictation_service/src/replacements.rs`: `add`, `learn`.
- `crates/toolcrab_dictation_service/src/voice.rs`: `add`.
