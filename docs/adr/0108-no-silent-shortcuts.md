# 0108. A shortcut is done properly, not done, or recorded as a known limit

- Status: Accepted
- Date: 2026-12-28

## Context

The comment audit of 2026-12-28 found 28 "excuse" comments. Each admitted that the code next to it
was a shortcut: "for now", "hack", "should really …", "known to fail".

[0001](0001-code-comments.md) bans such comments. The ban alone does not make the code better. When
only the comment is deleted, the weak code stays and nothing shows that it is weak.

The same day an unused parameter, `model_speed`, turned out to be an unfinished workaround. It was
meant to speed the voice up and so hide a machine that cannot keep up. The owner decided that such
code is removed, and that a limit is discussed with the owner before it is accepted.

## Decision

A piece of work has one of three outcomes:

1. It is done properly now.
2. It is not done, and the final report says so.
3. A real limit stands in the way: an OS, a library, a measurement or a cost. The owner decides
   whether to accept it. Only then does the limit get a "known limit" ADR, and the item gets the
   `Decision record:` line.

An agent or a session never accepts a limit on its own. It stops that part and reports the limit,
the options and its own pick. An agent that may accept limits alone will turn every hard task into a
"limit", and the owner is the one who pays the cost.

A workaround that hides a symptom and leaves its cause is a shortcut too. Code that no caller uses
is removed, not kept "for later".

A known-limit ADR has a title that starts with "Known limit:" and holds four parts:

- what is wrong or missing;
- why it is not fixed now;
- what the proper fix is;
- what makes us look again: an event or a measure, not a date we hope for.

A small exception in the code states its reason where the tool can see it:

- a silenced lint: `#[expect(lint, reason = "…")]` or `#[allow(lint, reason = "…")]`;
- an ignored test: `#[ignore = "…"]`;
- an assumption: the message of the assert.

An error that is dropped on purpose has its reason in the doc of the item. Committed code has no
`todo!()`, `unimplemented!()` or `dbg!()`.

The final report of a session or an agent names every shortcut taken and every part left undone. A
bug found on the way that is outside the change becomes a GitHub issue or an entry in the task's fix
plan.

## Options considered

- **Keep excuse comments as `TODO` lines.** Rejected: they go stale, and nobody lists them.
- **GitHub issues only.** Rejected as the only place: the code does not point to them, so a reader
  of the code does not learn about the limit. Kept for bugs outside the change.
- **Known-limit ADRs.** Chosen: the code points to the ADR, CI checks the link, and the index lists
  the limits.

## Consequences

- The known limits are listed in one place, each with its proper fix.
- There are more ADRs to write and to keep true.
- A part that meets a limit waits for the owner's answer.
- No check can prove that code is weak but silent. The rule rests on review, tests and the final
  report.
- The workspace clippy lints `todo`, `unimplemented`, `dbg_macro`, `allow_attributes_without_reason`
  and `ignore_without_reason` catch the forms that a tool can see. Their level is `warn`, and CI runs
  clippy with `-D warnings`, so each is an error there.

## Code

No Rust code. The docs and settings that carry the rule:

- `CLAUDE.md`, section "No shortcuts": the rule for agents that start a session here.
- `docs/adr/README.md`: when to write a known-limit ADR, and its four parts.
- `Cargo.toml` at the root, `[workspace.lints.clippy]`: the five lints. Each crate takes them with
  `[lints] workspace = true`.
- `.github/workflows/ci.yml`, jobs `linux`, `windows` and `macos`: the clippy step with
  `-D warnings`.
