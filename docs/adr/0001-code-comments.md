# 0001. No new plain comments in Rust code

- Status: Accepted
- Date: 2026-12-28

## Context

Coding agents wrote most of the comments in this code base. Many of them restate the code, go
stale, or excuse a shortcut that later code then copies. Some hold a real decision, but a decision
buried in a comment is not found by someone who does not open that file.

## Decision

Rust code under `crates/` gets no new plain comments (`//` and `/* */`). What a comment would say
goes to one of these places:

| What it says | Where it goes |
| --- | --- |
| What the code does or expects | The code: names, types, assert messages, `#[expect(…, reason = "…")]` |
| The contract of an item | Its `///` doc ([0109](0109-doc-comments-state-the-contract.md)) |
| A decision and its reasons | An ADR in this folder |
| Unfinished work or a bug outside the change | A GitHub issue or the task's fix plan |
| A real limit that keeps the code weaker than it should be | A "known limit" ADR ([0108](0108-no-silent-shortcuts.md)) |

Two kinds of comment stay:

- `///` and `//!` docs: the contract of an item needs a place next to it, and editors and rustdoc
  show it there ([0109](0109-doc-comments-state-the-contract.md)).
- `// SAFETY:`, next to the `unsafe` code it justifies.

A decision keeps its reason in an ADR and its place in the code through a line in the doc comment of
the item it rules: ``/// Decision record: `docs/adr/NNNN-kebab-title.md`.`` CI checks that each such
line names an existing ADR, and that each ADR about Rust code is named by at least one.

A script in CI enforces this. Its baseline holds the number of plain comment lines per file, and
a number only goes down. The rule reaches an agent three times: `CLAUDE.md` before it writes, a
hook right after an edit, and CI before a merge. The existing comments are removed over time with
the `/delete-comment` skill.

## Consequences

- A decision has one place, a number to refer to, and a status.
- No pull request can add to the old comments unnoticed: raising a count is a visible edit of the
  baseline.
- A local "why" is now one hop away from the code, and a reader can miss it.
- An ADR's Code section can go stale when code is renamed. The `Decision record:` line moves with
  the code, so it is the link that CI checks.
- Code that moves to another file with its comments needs a hand edit of the baseline.
- Clippy has no lint that bans comments, so the check is our own script with its own Rust scanner,
  and we maintain it.
- The check counts lines, so swapping one old comment for a new one in the same file passes.
- The check does not verify that a `// SAFETY:` comment stands at `unsafe` code.
- The ban does not cover doc comments. They can still restate the code or go stale. The docs
  build in CI fails on a broken link ([0109](0109-doc-comments-state-the-contract.md)); only review
  catches the rest.

## Code

- `scripts/comments/comment_ratchet.py`: the check; `scan` finds the comments, `compare` and
  `over` hold the ratchet's rules.
- `scripts/comments/baseline.txt`: the counts per file.
- `scripts/adr/adr_links.py`: the check of the `Decision record:` lines.
- `.github/workflows/ci.yml`, job `linux`: runs both checks and their tests.
- `CLAUDE.md`: the rule, for agents that start a session here.
- `.claude/settings.json`, `.claude/hooks/comment_check.py`: the hook, which runs the check with
  `--gains-only` on the edited file after each edit of a Rust file.
- `.claude/skills/delete-comment/`: the skill that removes existing comments.
