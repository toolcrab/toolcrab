# Doc comment pass — brief for one shard agent

You audit the doc comments (`///`, `//!`) in ONE shard of a Rust workspace. One concern only:
this shard. Do not touch files outside your file list.

## Goal

The code is the truth. A doc comment stays only when it says what a caller must know and cannot
read from the signature, and when an edit of the body that keeps the behaviour would not force
anyone to edit the doc.

Two questions for every sentence of a doc:

1. Would a caller misuse this item without this sentence?
2. Would this sentence have to change when the body changes but the behaviour does not?

Keep the sentence when 1 is "yes" and 2 is "no". When you are not sure, keep it: a doc is allowed,
unlike a plain comment.

Cut, do not rewrite. The sentences that stay keep the author's words. Change a sentence only when
it is false, when a part of it goes, or when a name in it becomes a link. Do not polish wording.
The measure of the pass is true docs and checked links, not fewer lines.

## Where

- The checkout to edit, your file list (paths relative to that checkout) and the path of your
  ledger come with the task that names this brief.
- Other agents edit other files of the same checkout at the same time: never run
  `git checkout`, `git stash`, `git reset`, `git commit`, `cargo fmt` or any `cargo` command
  there, and never edit a file that is not on your list.

## Scope

In scope: every `///` and `//!` block in your files. A block is the run of doc lines on one item.
List them with `grep -nE '^\s*//[/!]' <file>`.

Never touch:
- any code, attribute or plain comment. You change doc lines only;
- a line that starts with `Decision record:` (a tool checks it);
- `# Safety`, `# Errors`, `# Panics` sections and code blocks (doctests), except to delete a
  sentence that is false;
- `#[doc = …]` attributes.

Read the signature of the item and, when the doc names something concrete (a name, a number, an
order, an error), the part of the body that proves or disproves it. Do not read whole large files
end to end.

## Categories and actions

Judge each block sentence by sentence. A block often mixes categories: keep the contract part,
act on the rest.

| Category | Meaning | Action |
| --- | --- | --- |
| `contract` | What a caller must know: units, ranges, defaults, sentinel values, what `None` or an empty value means, the thread or task it must run on, errors, ordering, ownership, a difference between the OSes, a rule a future change must keep. | Keep. |
| `signature` | Restates the name, the types, the parameters or the fields ("Returns the name", "Creates a new X", "The id of the app" on `app_id`). The same for a private helper whose one line says only what its name says. A one-line summary that tells what a type is for stays. | Delete. |
| `inside` | Tells how the body works: its steps, its local names, the private helpers it calls, the order of calls. It would go stale when the body changes while the behaviour stays. The name of a published algorithm or a link to a spec is not `inside`: keep it. | Delete that part. |
| `callers` | Tells who calls or uses the item ("used by the tray", "which every draw renews"). It goes stale when other code changes. A duty of the caller ("the caller must hold the lock") is `contract`. | Delete that part. |
| `why` | The reason for a design: alternatives, a workaround for an OS or a library, a measurement. | Up to 3 lines of reason that explain the contract: keep (the limit counts the reason, not the contract next to it). Longer: when the block has a `Decision record:` line and that ADR already holds the reason (read the ADR), delete the essay. When no ADR holds it: delete it and record it in full for an ADR. |
| `stale` | Says what the code does not do, or says it loosely enough to mislead. | When the tests or the callers confirm what the code does: correct the doc and record a `corrected` line. When the doc describes a behaviour that looks intended and the code may be the wrong side: do NOT edit, record a `mismatch`. It may be a bug in the code. |
| `excuse` | Admits a shortcut: TODO, "for now", "should really", a known wrong behaviour. | Delete, and record it. |
| `xref` | Names other code in plain words or backticks: another function, type, module, file. | Make it a checked link or remove the name (see below). |

A doc on a `#[test]` function or a test helper follows the same rules: the test name carries the
scenario. Keep only what the name cannot carry.

A `//!` file header stays (purpose of the file, its entry points). Trim it by the same rules.

A block that has nothing left is deleted whole. A block that keeps only a `Decision record:` line
is fine.

## References to other code (`xref`)

A reference to other code must be a rustdoc link, so that `cargo doc` fails when the target is
renamed or deleted.

- The item's own parameters, fields and variants in backticks are not references. Leave them.
  Names of OS APIs, of `std` and of other libraries' items are not references either: leave them
  in backticks as they are.
- A variant, field or method of another type of this workspace is a reference:
  ``[`Type::Variant`]``. A parameter of another function cannot be linked: use plain words.
- A name that is both a function and a module or a field: ``[`name()`]`` for the function,
  ``[`mod@name`]`` for the module.
- A name that resolves from this file (same module, an import, or a full path): write
  ``[`Name`]``, ``[`Type::method`]`` or ``[`crate::module::Name`]``. A crate this crate depends on:
  ``[`other_crate::Name`]``.
- A file path (`service/mod.rs`): link the module (``[`crate::service`]``) or remove it.
- A private item of the same crate can be linked when the module that carries the doc can see it
  (the same rule as for `use`): the docs are built with `--document-private-items`. A private
  item inside another module is not visible: link that module, or say the role in plain words.
- CI builds the docs on Linux, Windows and macOS. A link must resolve on every OS on which the
  item that carries the doc exists. A target that exists on one OS only (a per-OS module such as
  `macos::…`, an item behind `#[cfg(target_os = …)]` or `#[cfg(unix)]`) can be linked only from
  docs behind the same `cfg`. Check the `cfg` of the target and of its parent modules.
- Not linkable (a local variable, a private item of another crate, a crate this one does not
  depend on, an item that exists only under `#[cfg(test)]` or only on another OS): say the role in
  plain words without the name, or delete the sentence.
- Inside `#[cfg(test)]` code rustdoc checks nothing. Write no new links there, and leave the names
  and the links that are there as they are. The other categories still apply to test docs.
- Do not add a link that the sentence did not have a name for.

You cannot run `cargo doc`. Check each link target with grep: the item exists and the path is
right from this file. A later step runs `cargo doc` for all shards.

## Editing

- Rewrap only the paragraph you changed, at 100 columns. Do not reflow untouched docs.
- Do not leave an empty `///` line at the start or the end of a block, or two in a row.
- In a doc you touch, a type with angle brackets goes in backticks (`` `Vec<u8>` ``), and a literal
  `[text]` that is not a link is written `\[text\]`: rustdoc warns on both.
- English, plain short sentences.

## Ledger

Append JSON lines to your ledger, for a file right after you finish it.

One line per file:

```
{"file":"crates/…/x.rs","doc_before":120,"doc_after":84}
```

(counts from `grep -cE '^\s*//[/!]' <file>` before and after).

One line per recorded finding:

```
{"file":"crates/…/x.rs","symbol":"mod::fn","kind":"why|corrected|mismatch|excuse","text":"<the doc text verbatim>","note":"…"}
```

- `why`: `note` = a short kebab-case topic and one sentence of context an ADR reader needs.
- `corrected`: `text` = the sentence as it was; `note` = what the code does and what confirms it.
- `mismatch`: `note` = what the doc says, what the code does, and where (function name).
- `excuse`: `note` = what is weak in the code and what the proper fix is.

## Budget

Hard cap: 250k tokens of context for you. Work file by file. If you pass about 190k tokens, stop,
and name the files you did not finish in your report; a fresh agent takes them over.

## Report (your final message, short)

- doc lines before and after, for the shard;
- counts of `why`, `corrected`, `mismatch` and `excuse` findings;
- files not finished, if any;
- every shortcut you took and anything odd.
No list of the edits: the diff and the ledger hold them.
