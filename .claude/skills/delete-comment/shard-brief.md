# Comment audit — brief for one shard agent

You audit the plain code comments in ONE shard of a Rust workspace and delete most of them.
One concern only: this shard. Do not touch files outside your file list.

## Where

- The checkout to edit, your file list (paths relative to that checkout) and the path of your
  ledger come with the task that names this brief.
- Other agents edit other files of the same checkout at the same time: never run
  `git checkout`, `git stash`, `git reset`, `git commit`, `cargo fmt` or any `cargo` build
  there, and never edit a file that is not on your list.

## Scope

In scope: every plain comment in your files — a `//` line comment (also a trailing one after
code) and a `/* */` block. Consecutive `//` lines are ONE comment.

Out of scope, never touch:
- doc comments `///`, `//!`, `/** */`, `/*! */`;
- `// SAFETY:` comments on `unsafe` code (all their lines);
- tool directives and markers (anything a tool reads, a licence header);
- `//` inside a string literal (`"https://…"`), which is not a comment;
- all code. You change nothing but comments. No renames, no refactors, no new asserts.

List the candidates with:
`python3 scripts/comments/comment_ratchet.py --list <file>…`
Read enough code around each comment to judge it (the item it sits in; for "stale", grep the
names it mentions). Do not read whole large files end to end: read windows around the comments.

## Categories and actions

For each comment choose exactly one:

| Category | Meaning | Action |
| --- | --- | --- |
| `tautology` | Repeats what the code, the names or the test name already say. A test comment that restates its own `assert` or the test's name is a tautology. | Delete. |
| `stale` | Names code, behaviour or history that is no longer there or no longer true (verify by grep), or narrates a past change ("was X before", "moved from"). | Delete. |
| `excuse` | Covers for a hack: TODO / FIXME / "for now" / "temporary" / "good enough" / "should really" / a known wrong or partial behaviour that is left as it is, an ignored error with a hand-wave, a magic sleep or retry "to be safe", duplicated logic "because simpler". | Delete, and record it for a GitHub issue. |
| `decision` | An important, non-obvious decision: a choice between alternatives, a workaround for an OS / library / hardware behaviour, an invariant or protocol that spans more than the next statement, a why-not-the-obvious-way. A reader could not recover it from the code. | Delete, and record it in full for an ADR. |
| `local` | A non-obvious note that only has meaning next to its one statement (a gotcha of this exact line, the meaning of a magic value, the step of a long test scenario that no name carries) AND whose removal would likely make a reader misuse or break the code. | Keep in the code. Record why. |

Rules for judging:
- Be strict. The default for a comment that tells nothing new is `tautology`. `local` is the
  exception, not the safe choice: use it only when the deletion test fails ("would a reader
  misuse this code without it?" — yes).
- A workaround or an OS quirk with a real reason is `decision`, not `excuse`. It is `excuse` only
  when the code is knowingly wrong, partial or a shortcut that someone should fix.
- When a comment mixes a tautology with a real decision, classify by the valuable part.
- A `decision` whose content is already written in the `///` doc of the same item is a
  `tautology` (the doc holds it).
- Deleting a comment must not break the build: if the comment is the only content of a block
  (`else { // nothing }`, a match arm `=> {} // …`), keep the code as it is and delete the
  comment only if the block is still valid Rust and reads fine; do not restructure code. If
  removal would leave an empty `else {}` or a similar lint risk, classify `local` and keep it.
- When you delete a full-line comment, delete its whole lines, and do not leave a doubled blank
  line or a blank line at the start of a block.

## Ledger

Append one JSON object per comment (one line each) to your ledger:

```
{"file":"crates/…/x.rs","line":123,"category":"tautology|stale|excuse|decision|local","lines":2}
```

- `line`: the first line of the comment as it was BEFORE your edits to that file (take the
  numbers from the `--list` output you take before you edit the file). `lines`: how many source lines it took
  (a trailing comment counts 0 lines, since its line stays).
- For `excuse`, `decision` and `local` add:
  - `"text"`: the comment verbatim, joined into one string;
  - `"symbol"`: the enclosing function / type / test (`mod::fn` form), so it can be found
    without a line number;
- For `excuse` also `"hack"`: one or two sentences — what is hacky in the code and what a proper
  fix would be.
- For `decision` also `"topic"`: a short kebab-case topic that groups related decisions
  (`windows-audio-sessions`, `clipboard-own-writes`, …) and `"why"`: one or two sentences of
  context a reader of an ADR needs that the comment itself assumes (what the code around does).
- For `local` also `"reason"`: why a reader would misuse the code without it.

Write the ledger lines for a file right after you finish that file, so nothing is lost.

## Budget

Hard cap: 250k tokens of context for you. Work file by file. If you pass about 190k tokens,
stop, and name the files you did not finish in your report; a fresh agent takes them over.

## Report (your final message, short)

- counts per category (comments and deleted source lines);
- files not finished, if any;
- anything odd (a comment a tool seems to read, a file that would not edit cleanly).
No list of the comments: the ledger holds it.
