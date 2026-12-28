# ADR writer — brief for one group

A comment audit deleted code comments that held real decisions. Each deleted decision is one line
of your input file. You turn them into architecture decision records (ADRs), so nothing of value
is lost. One concern only: the ADRs of your group.

## Where

- The checkout to work in, your group letter `<G>` and your input file come with the task that
  names this brief. The input holds one JSON object per line: `file`, `symbol` (enclosing fn /
  type / test), `topic` (a rough grouping hint by the auditor), `text` (the deleted comment,
  verbatim), `why` (the auditor's framing, written from a window of code and NOT verified).
- Format and rules: read `docs/adr/README.md` and `docs/adr/0001-code-comments.md` first, and
  match their template, tone and length.
- Output: new files `docs/adr/<G>-kebab-title.md` (the letter of your group instead of a number;
  a later step numbers them). Title line `# <G>. Title`. Status `Accepted`, today's date.
- Other agents write ADRs of other groups into the same folder: create only `<G>-…` files,
  edit nothing else (not the README index, not `.rs` files, not other ADRs). No git commands that
  change state, no cargo.

## How

1. Read all your entries, then plan the ADRs: group entries into coherent decisions. The `topic`
   hints are narrow; merge related ones (several Windows audio topics make a few ADRs, not ten).
   Aim for one ADR per decision area a maintainer would look up, usually 3–15 entries each. A
   lone entry that fits nowhere and matters gets a short ADR of its own; a lone entry that is a
   trivial local note goes to the "dropped" list of your report instead.
2. `text` is the source of truth. Use `why` only to frame it, and when `why` claims something the
   `text` does not say, check it in the code at `file` / `symbol` (read a window, not the file)
   or leave the claim out. Never invent a reason, an alternative that was "considered", a number
   or a history. If the reason is not known, write the decision and its effect only.
3. Before writing an ADR, grep `ARCHITECTURE.md` and `docs/practices/` for its subject. If the
   decision is already written there, the ADR says so in Context with a link to that section and
   keeps only what is new. If all of it is there already, write no ADR and list the entries
   under "already documented" in your report.
4. Each ADR: Context (the problem and the facts that limit the choice — OS, library or hardware
   behaviour), Decision (what the code does; when several entries, a short list of rules, each
   one a full sentence a reader can act on), Consequences (what it costs, what must stay true
   when someone changes the code), Code (crate-relative paths and symbols, never line numbers).
   Every entry you use must be recognisable in some rule of its ADR: a maintainer who would have
   read the comment must find the same warning here.
5. Tests: when the entry sat in a test, the rule is about what the test protects or how its
   fixture must be built. Name the test in Code.
6. Plain, short English, as the README. No filler, no restating of obvious code. An ADR is
   usually 25–70 lines.

## Budget

Hard cap: 250k tokens of context. If you pass about 190k, stop and report which entries (by
`topic`) are not written yet.

## Report (final message, short)

- the ADR files written, each with its number of entries;
- entries dropped as trivial (count, and the topics);
- entries already documented elsewhere (count, where);
- claims of `why` you found wrong in the code, if any;
- entries not done, if any.
The four counts must add up to the number of lines of your input.
