# ADR back-references — brief for one group

Decisions were moved out of code comments into ADRs (`docs/adr/NNNN-title.md`). Each ADR names
its code in a `## Code` section. The code must point back: the item a decision belongs to carries
one line in its doc comment that names the ADR. You add those lines for one group.

## Where

- The checkout to work in, your input file and the range of ADR numbers of your group come with
  the task that names this brief.
- Input: one JSON object per line, one per decision that was moved: `file`, `symbol` (the
  enclosing fn / type / test, `mod::fn` form), `topic`, `text` (the deleted comment).
- Other agents edit other crates of the same checkout at the same time: edit only `.rs` files
  named in your input and the ADRs of your range. No git commands that change state, no
  `cargo` at all (no fmt, no build).

## The line

```rust
/// Decision record: `docs/adr/NNNN-kebab-title.md`.
```

Exactly this form: the repository-relative path of the ADR in backticks, a full stop.

## How

1. For each entry find its ADR: the ADR of your range whose `## Code` section names the entry's
   file and symbol, and whose rules hold the entry's `text`. `grep -l` the symbol's last segment
   in `docs/adr/` of your range, then confirm by reading the rule. A few entries have no ADR on
   purpose (already written in `ARCHITECTURE.md`, or dropped as trivial): skip them and count
   them in the report.
2. Put the line on the item the entry's `symbol` names. Several entries of one item and one ADR
   make ONE line. An item with decisions in two ADRs gets two lines.
3. Placement:
   - The item has a `///` doc: add an empty `///` line and then the line, at the end of the doc
     block (above the attributes such as `#[test]`, `#[cfg(…)]`, `#[derive(…)]`).
   - The item has no doc: add the single line above its attributes.
   - The decision is about the whole file or module: add an empty `//!` line and
     ``//! Decision record: `docs/adr/….md`.`` at the end of the file's `//!` header.
4. Only on these items, since a doc comment anywhere else is a compiler warning and the build
   denies warnings: `fn` (also in `impl` and `trait`, also `#[test]` fns), `struct`, `enum`,
   `trait`, `type`, `const`, `static`, `mod`, an enum variant, a struct field. NEVER on a
   statement, a `let`, an expression, a match arm, a macro invocation (`thread_local!`,
   `lazy_static!`, any `name! { … }`), a `use`, an `extern` block, an `impl` block header, or a
   generic parameter. If the symbol is one of those, go up to the enclosing `fn` or to the
   file's `//!` header.
5. If the `## Code` section of the ADR does not name the item you marked, add it there (file and
   symbol, in the style that section already uses). Change nothing else in an ADR.
6. Do not reword, move or delete any existing doc or code. Do not add any other comment.

## Budget

Hard cap: 250k tokens of context. Work file by file (sort the entries by file first). If you
pass about 190k, stop and name the entries not done.

## Report (final message, short)

- lines added, files touched, ADRs referenced out of the ADRs of your range (name the ADRs of
  your range that got no reference, with the reason);
- entries skipped as "no ADR" (count, topics);
- entries where you went up to the enclosing fn or the file header (count);
- `grep -c 'Decision record: `docs/adr/' …` total over your files, and confirm that every path
  you wrote exists (`ls`);
- entries not done, if any.
