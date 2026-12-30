# 0069. Token-shaped test values are built at run time

- Status: Accepted
- Date: 2026-12-28

## Context

The tests of the secret detector need values that look like real tokens of GitHub, Slack, AWS and
others. Secret scanners look for exactly these shapes in source files and would flag the repository.

## Decision

- In the detector's tests a provider token or a private key block that a secret scanner would flag by
  its shape is never one literal. A test builds the value from parts at run time:
  `token(&["sk", "-"], 48)` joins the parts of the prefix and adds a tail of that length.
- The tail comes from `ALNUM`, a text that visibly says `Fake`.
- No value carries a valid checksum.
- Made-up passwords, connection strings and readable names stay literals (`password=hunter2`,
  `sk-this-is-a-long-kebab-name`): they have no provider's shape.

A new test anywhere in the repository that needs such a value follows the same rules. Outside the
detector it takes the value from `toolcrab_core::testing`: `fake_token` or `fake_private_key`. The
detector's tests keep their own `token`, because `toolcrab_secret` does not depend on `toolcrab_core`.

## Consequences

- A failing test shows the built value, but a search for it in the source finds nothing.
- A token copied from a real provider must not be pasted into a test.

## Code

- `toolcrab_secret/src/tests.rs`: `ALNUM`, `tail`, `token`.
- `toolcrab_core/src/testing.rs` (feature `test-support`): `fake_token`, `fake_private_key`.
