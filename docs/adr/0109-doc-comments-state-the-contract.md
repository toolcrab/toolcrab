# 0109. A doc comment states the contract, and its references are checked links

- Status: Accepted
- Date: 2026-12-28

## Context

The owner's goal: the code is the truth, and an edit of the code must not force anyone to update
comments.

[0001](0001-code-comments.md) bans new plain comments, but not doc comments (`///`, `//!`). After
it, the Rust code had 445 plain comment lines and 30,406 doc comment lines. The doc lines were about
6 % of 501,023 lines.

A pilot pass over 19 files (590 doc lines) found 6 docs that said what the code no longer does, so
a full pass was run. It took place on 2026-12-28 and covered all 665 Rust files with doc comments:

- **Length.** 30,406 doc lines had become 30,198 when the pass ended, which is 0.7 % fewer. The
  docs were already short: 67 % of the doc blocks are one line, and 13 % of the doc lines sit in
  blocks of 5 lines or more. The gain of the pass is not length.
- **Truth.** It corrected 248 doc statements that the code no longer matched. In 11 more places the
  code may be the wrong side. They went to the fix plan, and the docs there are unchanged.
- **References.** Other code was named in plain backticks, which no tool checks. The pass changed
  about 520 files; in most of them names became rustdoc links.
- **Reasons and shortcuts.** 2 reasons became ADRs: [0110](0110-launcher-typo-check.md) and
  [0111](0111-dictation-final-chunks.md). 3 admitted shortcuts were recorded.

Before the pilot, the rustdoc build had 25 warnings: 19 unclosed HTML tags, 4 links from public docs
to private items and 2 unresolved links.

## Decision

Doc comments stay allowed. There is no ban on them and no ratchet on their line count.

**A doc states the contract of its item.** The contract is what a caller must know and cannot read
from the signature: units, ranges, defaults, sentinel values, what `None` or an empty value means,
the thread or task it must run on, errors, ordering, ownership, a difference between the OSes, a
rule a future change must keep.

**A doc does not restate the signature**: the name, the types, the parameters.

**A doc does not tell how the body works**: its steps, local names, private helpers, the order of
calls. The test: would this sentence have to change when the body changes but the behaviour does
not? Then it does not belong in the doc.

**A doc does not name its callers.** A duty of the caller is contract.

**A reason of up to 3 lines may stay** when it explains the contract. A longer one goes to an ADR,
and the item gets the `Decision record:` line.

**A reference to other code is a rustdoc link**: ``[`Name`]``, ``[`Type::method`]`` or
``[`crate::module::Name`]``. It is never a bare name in backticks. The docs build then fails when
the target is renamed or deleted.

- The item's own parameters, fields and variants stay in plain backticks. So do the names of OS and
  library APIs.
- Some code cannot be linked: a local variable, a private item that this module cannot see, an item
  of a crate this one does not depend on, an item that exists only under `#[cfg(test)]` or only on
  another OS. The doc says it in plain words, without the name.
- A doc that exists on every OS does not link an item that exists on one OS only: the link would
  break on the others. Only a doc behind the same `cfg` may link it.
- Test docs get no links, because rustdoc does not see code under `#[cfg(test)]`. The name of a test
  carries its scenario.

**CI builds the docs** in all three jobs (`linux`, `windows`, `macos`), after clippy:

```sh
RUSTDOCFLAGS="-D warnings -A rustdoc::private_intra_doc_links" \
  cargo doc --no-deps --workspace --document-private-items
```

- `-D warnings` makes a broken link fail the job.
- `--document-private-items` builds the private items, and `-A rustdoc::private_intra_doc_links`
  lets a public doc link one. The crates are an app, not a published library, so the readers of the
  docs are the people who read the code.
- All three jobs run it, because each OS compiles only its own `cfg` modules. Only the job of an OS
  proves the links inside the code of that OS. The step is cheap: on macOS it took 15 s after clippy
  had built the dependencies.

The full pass brought the old docs to this rule. A doc that still breaks it is corrected when its
file is touched, or by another `/delete-comment docs` pass.

## Options considered

- **Ban doc comments like plain ones.** Rejected: the contract needs a place next to the item, and
  rustdoc and editors show it there.
- **A ratchet on the number of doc lines.** Rejected: a count says nothing about truth, and it would
  punish docs that state a contract.
- **`#![warn(missing_docs)]`.** Rejected: it forces docs that restate the signature.
  The one exception is `crates/pulse-native`, which keeps the lint: that crate is written as a
  stand-alone protocol library.
- **Leave the docs as they are.** Rejected: docs go stale silently, as the 248 corrected statements
  show.
- **Contract docs with checked links.** Chosen: a change of the body leaves the doc true, and the
  build finds a reference that broke.

## Consequences

- An edit that keeps the behaviour needs no edit of the docs.
- A rename or a deletion that breaks a link fails CI. The author then corrects the doc in the same
  change.
- Known limit: rustdoc does not build all docs, so the links in these places are not checked:
  - code under `#[cfg(test)]`;
  - code behind a feature that the docs build does not enable (`test-support`);
  - examples, benches and integration tests;
  - binaries with `doc = false`, such as `toolcrab-tts` of `crates/toolcrab_tts_helper`: its docs
    output has the same name as the library `toolcrab_tts`.
- The build checks links, not sentences. A doc that states a wrong contract, restates the signature
  or holds a bare name still passes; only review catches that.
- Each CI job runs one more step.

## Code

No Rust code. The files that carry the rule:

- `.github/workflows/ci.yml`: the docs step in the jobs `linux`, `windows` and `macos`.
- `CLAUDE.md`, section "Comments": the rule for agents that start a session here.
- `.claude/skills/delete-comment/docs-brief.md`: the brief for the pass over old docs.
