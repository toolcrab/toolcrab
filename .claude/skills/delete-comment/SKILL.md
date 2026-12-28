---
name: delete-comment
description: Audit the plain comments left in the Rust code, delete them or move what they hold (ADR, GitHub issue), and lower the comment ratchet. Use when asked to delete comments, run the comment audit, or lower the comment baseline. Argument - a path or crate to limit the pass, or `docs` for a pass over `///` and `//!` doc comments.
---

# /delete-comment

The rule and its reasons: `docs/adr/0001-code-comments.md`. The check:
`scripts/comments/comment_ratchet.py` (per-file baseline in `scripts/comments/baseline.txt`,
a count only goes down).

## 1. Measure

```sh
python3 scripts/comments/comment_ratchet.py --report        # totals, per crate
python3 scripts/comments/comment_ratchet.py --list [PATH…]  # each plain comment line
```

State the scope before you start: all of `crates/`, or the path given as the argument.
Never in scope: `// SAFETY:` on `unsafe` code, `vendor/`, comments a tool reads.
Doc comments (`///`, `//!`) are in scope only when the argument is `docs` (see the end).

## 2. Audit with subagents

Work on a branch (a worktree when other work is going on). Split the files that `--list` names
into shards of about 350 comment lines, by crate, at most 9 shards at a time. Start one subagent
per shard, all in one message, each with `shard-brief.md` of this folder as its brief plus its
file list and a ledger path under `.claude/tasks/<work-id>/`. The agents edit disjoint files and
never build, so they can share one worktree.

Each comment gets one category:

| Category | Action |
| --- | --- |
| `tautology` — repeats the code, the names or the test name | delete |
| `stale` — names code or behaviour that is gone, or narrates a past change | delete |
| `excuse` — covers for a hack, a shortcut, a known wrong behaviour, a guessed sleep | delete, record for a GitHub issue |
| `decision` — an important, non-obvious decision | delete, record for an ADR |
| `local` — bound to one statement, and a reader would misuse the code without it | keep; it stays in the baseline |

`local` is the exception. Before keeping one, try to say it in the code: a named constant instead
of a labelled magic value, a test name, an assert message, `#[expect(lint, reason = "…")]`. That
is a code change, so do it in a step of its own with a build, not in the audit pass.

## 3. Check the audit

- The diff under `crates/` removes comments only: every removed line is a `//` line, a blank
  line, or a code line that comes back without its trailing comment.
- Read every `excuse` entry yourself. A deliberate, reasoned limit is a `decision`, not an
  `excuse`.

## 4. Decisions → ADRs, and the way back

A deleted decision keeps two things: its reason, in an ADR, and its place, in the code.

1. Start ADR writers (one per 100–180 `decision` entries, grouped by area) with `adr-brief.md`.
   An ADR is one decision area with its rules, not one comment. The comment's text is the
   source of truth; the auditor's `why` is unverified.
2. Number their files with the next free numbers, in one step, and add them to the index in
   `docs/adr/README.md`.
3. Start one agent per group with `backref-brief.md`: the item each decision belongs to gets the
   doc line ``/// Decision record: `docs/adr/NNNN-title.md`.``
4. `python3 scripts/adr/adr_links.py` must pass: every path named in the code exists, and every
   ADR about Rust code is named by at least one item.

## 5. Excuses → issues

Group the `excuse` entries by the fix they need: one issue per fix, not per comment. Each issue
names the file and the symbol (no line numbers), what is wrong today, and the proper fix. Draft
them as files first; the repository is public, so the owner confirms before anything is filed.

## 6. Finish

```sh
cargo fmt --all
python3 scripts/comments/comment_ratchet.py --update   # lowers the baseline
python3 -m unittest discover -s scripts/comments
python3 scripts/comments/comment_ratchet.py            # the CI check
python3 -m unittest discover -s scripts/adr
python3 scripts/adr/adr_links.py
cargo clippy --workspace --all-targets -- -D warnings
```

Report: comments per category, lines deleted, the new totals of `--report`, the ADRs written,
the issues drafted, and what stays as `local` and why.

## A pass over doc comments (`docs`)

Doc comments are not banned. The rule and its reasons: `docs/adr/0109-doc-comments-state-the-contract.md`.
A `docs` pass brings old docs to that rule: it deletes what restates the signature or tells how the
body works, corrects what the code no longer does, turns a bare name of other code into a rustdoc
link, and moves a reason longer than 3 lines into an ADR.

1. Split the Rust files into shards of about 700 doc lines and at most 13,000 lines of code
   (count doc lines with `grep -cE '^\s*//[/!]'`). A larger shard does not fit one agent.
2. Start one subagent per shard, at most 9 at a time, each with `docs-brief.md` of this folder, its
   file list and a ledger path. The agents edit disjoint files and never build.
3. Prove that only doc lines changed: for each changed file, the lines that are not doc lines are
   the same as in `HEAD`.
4. Build the docs (the command is in `CLAUDE.md`, "Before a pull request") and fix the links that
   fail. macOS builds only its own `cfg` code: CI checks the Linux and Windows docs.
5. Ledger lines: `why` goes to an ADR (section 4 above), `mismatch` and `excuse` go to the fix
   plan or an issue, `corrected` is read by a reviewer.

The ratchet does not count doc lines. The measure of a `docs` pass is true docs and checked links,
not fewer lines: the first full pass made the docs 0.7 % shorter and corrected 248 false statements
(`docs/adr/0109-doc-comments-state-the-contract.md`).
