# 0078. The dictation id is not an argument named entry

- Status: Accepted
- Date: 2026-12-28

## Context

`dictation.get` is a `reads_content` command, as the clipboard's reads are ([ARCHITECTURE.md,
section 5](../../ARCHITECTURE.md#5-command-flow)). An `entry` argument of such a command is matched
against the clipboard.

## Decision

`dictation.get` takes its id as `id`. A test forbids the name `entry`.

## Consequences

- A new `reads_content` command outside the clipboard must not name an argument `entry`.

## Code

- `crates/toolcrab_dictation/src/commands.rs`: test
  `get_takes_the_id_by_another_name_than_the_clipboards_entry`.
