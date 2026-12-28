# 0069. Token-shaped test values are built at run time

- Status: Accepted
- Date: 2026-12-28

## Context

The tests of the secret detector need values that look like real tokens of GitHub, Slack, AWS and
others. Secret scanners look for exactly these shapes in source files and would flag the repository.

## Decision

- A value that a secret scanner would flag is never one literal; a few obvious fakes stay. A test
  builds the value from parts at run time: `token(&["sk", "-"], 48)` joins the parts of the prefix
  and adds a tail of that length.
- The tail comes from `ALNUM`, a text that visibly says `Fake`.
- No value carries a valid checksum.

A new test anywhere in the repository that needs such a value follows the same rules.

## Consequences

- A failing test shows the built value, but a search for it in the source finds nothing.
- A token copied from a real provider must not be pasted into a test.

## Code

- `toolcrab_secret/src/tests.rs`: `ALNUM`, `tail`, `token`.
