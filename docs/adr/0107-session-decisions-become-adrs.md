# 0107. A decision made in a working session becomes an ADR

- Status: Accepted
- Date: 2026-12-28

## Context

Most of the work on this repository happens in sessions with coding agents. A session ends or is
compacted, and its reasoning is gone: the discussion, the research, the options that lost. The
next session sees only the result and may do the same research again, or undo the choice.

The comment audit of 2026-12-28 showed the size of the problem: it found 590 decisions that lived
only in code comments.

## Decision

A decision reached in a session is saved as an ADR before the work is called done. It does not
matter how it was reached: in a discussion with the owner, by an agent alone, by research or a
spike, by measuring, or by a multi-agent workflow that compared options.

- The ADR says what was decided, why, what else was weighed and why it lost, and what the research
  found: numbers, sources, the experiment.
- It is written in the same change as the work. When nothing else changes, it is a change of its
  own.
- The rule also holds for decisions that are not about Rust code: process, tooling, release, scope.
  Such an ADR names docs or scripts under Code, or says "No code", and needs no reference line.
- A decision about Rust code also gets the `Decision record:` line on the item it rules
  ([0001](0001-code-comments.md)).

A choice is too small for an ADR when a reader can recover it from the code, or when it has no
alternative worth naming.

## Options considered

- **Code comments.** Banned by [0001](0001-code-comments.md), and not found by someone who does not
  open the file.
- **Chat transcripts or an agent's private memory.** They are not in the repository, so other
  people and later sessions do not see them.
- **Only `ARCHITECTURE.md`.** It describes how the code is, not why a choice was made. An ADR may
  link to it.

## Consequences

- A later session can read why, and does not redo the research.
- The folder grows, and each real decision costs the time to write it down.
- What is too small stays a judgement, so some ADRs will be missing and some not needed.
- No check can detect a decision that was made and not written. Only review and the habit can.

## Code

No code. The docs that carry the rule:

- `CLAUDE.md`, section "Decisions": the rule for agents that start a session here.
- `docs/adr/README.md`: when to write an ADR, and the template.
