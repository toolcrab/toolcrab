# 0118. Known limit: a Toolcrab path that Hermes masks is not understood

- Status: Accepted
- Date: 2026-12-29

## Context

Hermes hides what looks like a secret in the output of `hermes mcp get toolcrab --json`. A path can
look like one: a folder named like an API key (`sk-…`) or like a phone number. Hermes then prints
`/opt/sk-abc...3456/toolcrab` or `/Users/+491****5678/toolcrab`.

Toolcrab compares the command with its own path. A masked path is never equal, and it does not tell
whether the entry is ours. The standard install paths on macOS and Windows are not masked.

## Decision

A value that differs from ours and holds a mask (`...`, `***` or `«redacted`) is not understood. The
status is then unknown, not "another command", so Toolcrab does not remove an entry it cannot read.
The owner accepted this limit on 2026-12-28.

It is not fixed now because the hidden part cannot be recovered from the output, and the standard
install paths are not affected.

The proper fix is in Hermes: an output of `mcp get --json` that leaves the command as it is, or
marks which values are masked.

## Options considered

- **Compare the parts of the path around the mask.** It lost because it is a guess: two paths can
  differ only in the hidden part.

## Consequences

- With such a path the row always says that the answer was not understood. Disconnect changes
  nothing. The first Connect adds the entry, but reports an error, as the read after it is masked.
- The user can move Toolcrab to another folder, or remove the entry with Hermes' own command.
- A mask of a form that Toolcrab does not know reads as another command.
- We look again when Hermes changes how it masks, or when a user reports this row.

## Code

- `crates/toolcrab/src/agents/connect.rs`: `hermes_status`, test
  `a_hermes_value_that_was_masked_is_not_understood`.
